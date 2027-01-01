// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

pub use app_enums::*;
pub use buffer_size::*;
pub use event_classes::*;
#[cfg(feature = "file-transfer")]
pub use file::*;
pub use file_status::*;
pub use freeze_interval::*;
pub use header::*;
pub(crate) use parse_error::*;
pub use period::*;
pub use retry::*;
pub use sequence::*;
pub use shutdown::*;
pub use types::*;
pub use variations::*;

mod app_enums;
/// Types associated with device attributes (group 0)
pub mod attr;
mod buffer_size;
pub mod control;
#[cfg(test)]
mod enum_tests;
mod event_classes;
mod extensions;
mod freeze_interval;

#[cfg(feature = "file-transfer")]
pub(crate) mod file;
mod file_status;
mod header;
/// Measurement types, e.g. Binary, Analog, Counter, etc
pub mod measurement;
pub(crate) mod parse;
mod period;
/// Requests: what a master writes and an outstation reads
pub(crate) mod request;
/// Responses: what an outstation writes and a master reads
pub(crate) mod response;
mod retry;
mod sequence;
mod shutdown;
mod types;

#[rustfmt::skip]
pub(crate) mod variations;

pub(crate) mod format;
mod parse_error;

#[rustfmt::skip]
pub(crate) mod generated;

#[cfg(test)]
mod variation_tests;
