// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Shared termination types for sessions and connection runners.

use crate::app::Shutdown;
use dnp3_core::driver::{EndReason, LinkFault};

/// Communication sessions might be stopped due to being disabled, or due to being shutdown permanently
#[derive(Copy, Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum StopReason {
    /// Communication channel is temporarily disabled
    #[error("disabled")]
    Disable,
    /// Communication channel is permanently shut down
    #[error("shutdown")]
    Shutdown,
}

/// Why a session run ended: stopped by the user, or failed at the link layer or in I/O
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub(crate) enum RunError {
    /// Stopped by the user
    Stop(StopReason),
    /// The link layer failed
    Link(LinkFault),
    /// The underlying channel failed or closed
    Io(std::io::Error),
}

impl From<Shutdown> for StopReason {
    fn from(_: Shutdown) -> Self {
        StopReason::Shutdown
    }
}

impl From<StopReason> for RunError {
    fn from(x: StopReason) -> Self {
        RunError::Stop(x)
    }
}

impl From<LinkFault> for RunError {
    fn from(fault: LinkFault) -> Self {
        RunError::Link(fault)
    }
}

impl From<std::io::Error> for RunError {
    fn from(err: std::io::Error) -> Self {
        RunError::Io(err)
    }
}

impl From<Shutdown> for RunError {
    fn from(_: Shutdown) -> Self {
        RunError::Stop(StopReason::Shutdown)
    }
}

impl From<StopReason> for EndReason {
    fn from(reason: StopReason) -> Self {
        match reason {
            StopReason::Disable => EndReason::Disabled,
            StopReason::Shutdown => EndReason::Shutdown,
        }
    }
}

impl From<&RunError> for EndReason {
    fn from(err: &RunError) -> Self {
        match err {
            RunError::Stop(reason) => (*reason).into(),
            RunError::Link(fault) => EndReason::Link(*fault),
            RunError::Io(err) => EndReason::Io(err.kind().into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether two runs ended for the same reason, since an I/O error can't be compared itself
    impl PartialEq for RunError {
        fn eq(&self, other: &Self) -> bool {
            EndReason::from(self) == EndReason::from(other)
        }
    }
}
