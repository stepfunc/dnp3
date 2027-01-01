// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

pub use crate::app::point_type::PointType;
pub use config::*;
pub use session::*;
pub use setup::*;
pub use traits::*;

/// An outstation's database: its points, their configuration and events, and the updates
/// that change them
pub mod database;

mod config;
/// functionality for processing control requests
pub(crate) mod control;
/// the diagnostics of a READ
pub(crate) mod read_log;
pub(crate) mod session;
mod setup;
/// the headers each function supports
pub(crate) mod target;
mod traits;

#[cfg(test)]
mod tests;
