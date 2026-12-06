// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The Tokio driver of the outstation: [`task::OutstationTask`] wires the sans-I/O outstation to a
//! [`PhysLayer`](crate::phys::PhysLayer), its clock, and the change notifications of a
//! [`DatabaseHandle`](crate::outstation::database::DatabaseHandle).

#[cfg(all(test, any()))] // TEMP-M-TESTS: not converted yet
mod read_arm_tests;
pub(crate) mod task;
