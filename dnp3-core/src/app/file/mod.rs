// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

#[cfg(test)]
mod codec_tests;
mod error;
mod fields;
mod file_type;
mod g70v2;
mod g70v3;
mod g70v4;
mod g70v5;
mod g70v6;
mod g70v7;
mod g70v8;
mod permissions;
#[cfg(test)]
mod redaction_tests;
mod status;
#[cfg(test)]
mod tests;

pub(crate) use g70v2::*;
pub(crate) use g70v3::*;
pub(crate) use g70v4::*;
pub(crate) use g70v5::*;
pub(crate) use g70v6::*;
pub(crate) use g70v7::*;
pub(crate) use g70v8::*;

pub(crate) use error::*;
pub(crate) use fields::OptionalText;
use fields::{byte_length, format_auth_key};
pub use file_type::*;
pub use permissions::*;
pub use status::*;
