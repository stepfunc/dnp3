// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

pub use address::{EndpointAddress, ParseEndpointAddressError, SpecialAddressError};
pub(crate) use config::LinkConfig;
pub use config::{LinkErrorMode, LinkReadMode};
pub(crate) use role::LinkRole;

mod address;
mod config;
pub(crate) mod constant;
mod crc;
pub(crate) mod display;
pub(crate) mod error;
pub(crate) mod format;
mod function;
pub(crate) mod header;
pub(crate) mod layer;
pub(crate) mod parser;
pub(crate) mod reader;
mod role;
#[cfg(test)]
pub(crate) mod test_data;
