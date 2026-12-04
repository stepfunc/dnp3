// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The master's application layer: a sans-I/O core and the Tokio driver that runs it.
//!
//! [`core::MasterCore`] owns the associations and the transmit buffer, and schedules tasks. Each
//! task, or idle wait, runs as a [`core::Running`] that owns its solicited response phase and
//! stages requests and confirms, and never writes. [`task::MasterTask`] runs each one as a future
//! in the task's tracing span: it writes what the `Running` stages, waits for handle messages, the
//! deadline and the transport, and passes each fragment to it.

mod core;
mod phase;
pub(crate) mod read;
mod started;
pub(crate) mod task;

#[cfg(test)]
mod tests;
