// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

pub(crate) use task::*;

// first, so the documentation of `UserRequest` lists its file requests last
pub(crate) mod user_request;

pub(crate) mod auto;
pub(crate) mod command;
pub(crate) mod command_no_ack;
pub(crate) mod empty_response;
#[cfg_attr(not(feature = "file-transfer"), path = "no_file.rs")]
pub(crate) mod file;
pub(crate) mod read;
pub(crate) mod restart;
mod task;
pub(crate) mod time;
