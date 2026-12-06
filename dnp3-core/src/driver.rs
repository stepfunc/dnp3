// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! What a driver drives a master or outstation with
//!
//! A driver passes the time, a [`Now`](crate::driver::Now), into every call, and loops: it calls the role's `poll`,
//! which returns an [`Output`](crate::driver::Output). On [`Output::Transmit`](crate::driver::Output::Transmit) it writes the bytes of one frame and calls
//! [`Transmit::written`](crate::driver::Transmit::written). On [`Output::Wait`](crate::driver::Output::Wait) it steps the read arm, [`Wait::step`](crate::driver::Wait::step), until the
//! deadline: it writes the link-layer replies the role owes, reads into the space the role lends,
//! and hands the role the input that is ready, whose callbacks run in the future the role's
//! `handle` returns. A malformed frame the role is configured to close on ends the read arm with
//! [`ReadStep::Close`](crate::driver::ReadStep::Close). Each token borrows the role, so the steps can only be taken in the order
//! the role hands them out, and dropping one loses nothing: the next poll offers the same bytes,
//! and the read arm keeps what it read.
//!
//! When its connection ends, the driver ends the role's session with an [`EndReason`](crate::driver::EndReason).

pub use crate::link::error::LinkFault;
pub use crate::link::parser::LinkIdentity;
pub use crate::phys::PhysAddr;
pub use crate::transport::real::reader::ReceiveConfig;
pub use crate::transport::real::token::{
    Input, Output, Read, ReadStep, Reply, Role, Transmit, Wait,
};
pub use crate::transport::real::writer::Chunk;
pub use crate::util::clock::{MonotonicTime, Now};
pub use crate::util::end::{EndReason, IoFault};
