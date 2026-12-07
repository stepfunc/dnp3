// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The Tokio driver of the master: [`task::MasterTask`] passes the sans-I/O master the time,
//! writes what it offers, reads what its receive side asks for, waits for handle messages and the
//! deadline, and hands it the input the receive side yields.

mod driver;
pub(crate) mod task;
#[cfg(test)]
mod tests;
