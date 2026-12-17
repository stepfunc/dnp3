// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The bytes between the harness and a core, encoded and checked here rather than with the core's
//! own code, so a bug in the core's link or transport layer can't hide itself

mod app;
mod driver;
mod events;
mod frame;
mod iin;
mod links;
mod transport;

pub(crate) use app::*;
pub(crate) use driver::*;
pub(crate) use events::*;
pub(crate) use frame::*;
pub(crate) use iin::*;
pub(crate) use links::*;
pub(crate) use transport::*;
