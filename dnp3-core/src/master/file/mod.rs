// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

pub use error::*;
pub use reader::*;
#[cfg(feature = "file-transfer")]
pub use transfer::*;

pub(crate) use detail::*;

#[cfg_attr(not(feature = "file-transfer"), path = "no_detail.rs")]
mod detail;
mod error;
mod reader;
#[cfg(feature = "file-transfer")]
mod transfer;
