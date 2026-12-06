// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! What a driver drives a master or outstation with
//!
//! A driver passes the time into every call that can act on it: a [`Now`] to `poll`, to an
//! input's `handle` and to [`Transmit::written`], which may stamp what they send with wall time,
//! and a [`MonotonicTime`] to the master's other calls. It loops: it calls the role's `poll`, which
//! returns an [`Output`]:
//!
//! - On [`Output::Transmit`] it writes the bytes of one frame and calls [`Transmit::written`].
//! - On [`Output::Wait`] it steps the read arm with [`Wait::step`] until the deadline: it writes
//!   the link-layer replies the role owes, reads into the space the role lends, and hands the role
//!   the input that is ready, whose callbacks run in the future the role's `handle` returns. A
//!   malformed frame the role is configured to close on ends the read arm with
//!   [`ReadStep::Close`].
//! - On [`Output::Repoll`], which only the master returns, at the boundary of a piece of its work
//!   with nothing to send or wait for, the driver may take the requests its handles queued, then
//!   polls again.
//!
//! Each token borrows the role, so the steps can only be taken in the order the role hands them
//! out, and dropping one loses nothing: the next poll offers the same bytes, and the read arm keeps
//! what it read.
//!
//! A driver whose write of a [`Transmit`] or a [`Reply`] is cancelled, such as by a timeout or by a
//! message it must handle, either finishes that write before anything else, or keeps how many of
//! the chunk's bytes were written, and any flush still owed, until it calls `written`: the next poll
//! or step offers the same chunk again from its first byte, so writing it all again would send the
//! written bytes twice.
//!
//! When its connection ends, the driver ends the role's session: the master's
//! `end_session(reason, now)` fails the task in progress and the queued requests with the
//! [`EndReason`], and the outstation's `end_session()`, which has nothing to report, takes neither.
//! A driver that is dropped calls `abandon()` instead, which reports nothing, and each new
//! connection starts with `begin_session`, which first ends a session that didn't end.
//!
//! [`Now`]: crate::driver::Now
//! [`MonotonicTime`]: crate::driver::MonotonicTime
//! [`Transmit`]: crate::driver::Transmit
//! [`Reply`]: crate::driver::Reply
//! [`Output`]: crate::driver::Output
//! [`Output::Transmit`]: crate::driver::Output::Transmit
//! [`Output::Wait`]: crate::driver::Output::Wait
//! [`Output::Repoll`]: crate::driver::Output::Repoll
//! [`Transmit::written`]: crate::driver::Transmit::written
//! [`Wait::step`]: crate::driver::Wait::step
//! [`ReadStep::Close`]: crate::driver::ReadStep::Close
//! [`EndReason`]: crate::driver::EndReason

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
