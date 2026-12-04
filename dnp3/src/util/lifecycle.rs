// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Shared enablement and termination types for sessions and connection runners.

use crate::app::Shutdown;
use crate::link::error::LinkFault;
use crate::util::end::{EndReason, IoFault};

/// Just used to avoid bool in methods
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Enabled {
    /// Communication session is enabled
    Yes,
    /// Communication session is disabled
    No,
}

/// Communication sessions might be stopped due to being disabled, or due to being shutdown permanently
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum StopReason {
    /// Communication channel is temporarily disabled
    Disable,
    /// Communication channel is permanently shut down
    Shutdown,
}

impl std::fmt::Display for StopReason {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            StopReason::Disable => write!(f, "disabled"),
            StopReason::Shutdown => write!(f, "shutdown"),
        }
    }
}

/// Why a session run ended: stopped by the user, or failed at the link layer or in I/O
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) enum RunError {
    /// Stopped by the user
    Stop(StopReason),
    /// The link layer failed
    Link(LinkFault),
    /// The underlying channel failed or closed
    Io(IoFault),
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            RunError::Stop(err) => write!(f, "{err}"),
            RunError::Link(fault) => write!(f, "{fault}"),
            RunError::Io(fault) => write!(f, "{fault}"),
        }
    }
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

impl From<EndReason> for RunError {
    fn from(reason: EndReason) -> Self {
        match reason {
            EndReason::Disabled => RunError::Stop(StopReason::Disable),
            EndReason::Shutdown => RunError::Stop(StopReason::Shutdown),
            EndReason::Link(fault) => RunError::Link(fault),
            EndReason::Io(fault) => RunError::Io(fault),
        }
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

impl From<RunError> for EndReason {
    fn from(err: RunError) -> Self {
        match err {
            RunError::Stop(reason) => reason.into(),
            RunError::Link(fault) => EndReason::Link(fault),
            RunError::Io(fault) => EndReason::Io(fault),
        }
    }
}
