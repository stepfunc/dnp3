// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The master's application layer: a sans-I/O core and the Tokio driver that runs it.
//!
//! [`core::MasterCore`] owns the associations, the transmit buffer and the solicited response
//! phase. It schedules tasks and stages their requests and confirms, and never writes.
//! [`task::MasterTask`] runs each task the core schedules as one future in the task's tracing
//! span: it writes what the core stages, waits for handle messages, the core's deadline and the
//! transport, and passes each fragment to the core.

mod core;
mod phase;
pub(crate) mod read;
mod started;
pub(crate) mod task;
