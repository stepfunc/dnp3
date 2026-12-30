// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

pub use dnp3_core::app::FreezeInterval;
#[doc(inline)]
pub use dnp3_core::outstation::{
    ApplicationIin, BroadcastAction, BufferState, ClassCount, FreezeType, OperateType,
    OutstationApplication, OutstationConfig, OutstationError, OutstationErrorKind, PointIndices,
    PointType, RequestError, RestartDelay, UnsolicitedHold,
};

pub use builder::*;
pub use connection_state::*;
pub use handle::*;

pub(crate) mod builder;
mod connection_state;
/// An outstation's database: its points, their configuration and events, and the updates
/// that change them
pub mod database;
mod handle;
pub(crate) mod session;
#[cfg(test)]
mod tests;
