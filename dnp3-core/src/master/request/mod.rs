// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

pub(crate) use attribute::*;
pub use classes::*;
pub use command::*;
pub use deadband::*;
pub use general::*;
pub use read::*;

// without device attributes, a stand-in for one in a request
#[cfg_attr(not(feature = "device-attributes"), path = "no_attribute.rs")]
mod attribute;
mod classes;
mod command;
mod deadband;
mod general;
mod read;
#[cfg(test)]
mod tests;
