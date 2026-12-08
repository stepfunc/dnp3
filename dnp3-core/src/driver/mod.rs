// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Running a master or outstation on your own I/O: the tokens for its reads and writes, the time,
//! and why a session ends
//!
//! Call `begin_session` on your [`Master`](crate::master::Master) or
//! [`Outstation`](crate::outstation::Outstation), then `poll(now)` on the session it returns, in a
//! loop. Each poll returns an [`Action`], the one thing for your I/O code to do before it polls
//! again:
//!
//! - On [`Action::Transmit`] it writes the bytes the token offers and calls
//!   [`Transmit::written`].
//! - On [`Action::Input`] it runs the future the input's `handle` returns to completion, which
//!   runs the application's callbacks.
//! - On [`Action::Wait`] it reads into the space the token lends, until bytes arrive, the
//!   deadline passes if there is one, or something of its own needs the core, such as a request
//!   to queue or a changed database. It reports what it read with [`Read::received`].
//! - On [`Action::Close`], a malformed frame the core is configured to close on, it ends the
//!   session.
//! - On [`Action::Repoll`], which only the master returns, at the boundary of a piece of its work
//!   with nothing else to do, it may take the requests its handles queued.
//!
//! In [`Action<'_, C>`](crate::driver::Action), `C` is the [`Core`](crate::driver::Core) polled:
//! each token borrows it through the session, so while a token holds the borrow you can use its
//! operations and the compiler prevents another poll. Both cores use the same tokens.
//!
//! The loop keeps nothing between two polls, and the order in which things happen is the core's:
//!
//! - A link-layer reply the core owes in answer to a frame it read, such as the ACK to a link
//!   reset or to confirmed user data, or the answer to a link status request, goes on the wire
//!   before anything the core initiates and before the input that frame carried. While one is
//!   owed, a poll offers it and runs nothing else. A reply starts no timer.
//! - Input the core already holds is handed over before its timers run, so a response or a
//!   confirm that arrived in time isn't failed by a timeout that a late poll would notice first.
//! - Input is handed over only while no transmission is staged.
//! - A transmission is formatted once and offered a frame at a time, and a transmission that has
//!   started offers its next frame before anything else. Writing its last frame starts the timers
//!   that follow it, so [`Transmit::written`] takes the time.
//!
//! Dropping a token changes nothing: the next poll offers the same bytes to write, hands over the
//! same input, and keeps what was read. The one exception is a master's transmission whose
//! association is removed, which the removal drops.
//!
//! What your I/O code brings to the core between two polls can come in any order: bytes, the
//! time, and whatever its application asks for. One rule keeps that sound. **Before each poll,
//! check whether the application asked to stop, and apply what it queued**, such as a request to
//! disable communication. A poll can run callbacks and hand over the next input, so a stop that
//! the application requested from a callback then goes before both.
//!
//! [`Action::Transmit`] carries a deadline when a write that stalls would hold up something the
//! core has due: if the write hasn't finished by then, end the connection. A link-layer reply
//! that comes in place of a wait carries that wait's deadline.
//!
//! Your I/O code passes the time into every call that can act on it: a [`Now`] to `poll`, to an
//! input's `handle` and to [`Transmit::written`], and a [`MonotonicTime`] to the master's other
//! calls. Only the master's `poll` and its input's `handle` read a [`Now`]'s wall time, for a time
//! sync.
//!
//! Each new connection starts a session with the core's `begin_session`, and when the connection
//! ends, your I/O code ends the session. A master's session is the [`Session`] its
//! `begin_session` returns, whose `end(reason)` fails the task in progress and the queued requests
//! with the [`EndReason`] and hands the master back; dropping it, as when the I/O loop is
//! cancelled, ends it as [`EndReason::Shutdown`]. An outstation's session is the
//! [`outstation::Session`] its `begin_session` returns, which ends when it's dropped: the
//! outstation has nothing to report, so it takes no reason. Neither role's end takes a time. Only
//! a session polls, so each role lends its tokens only during one.
//!
//! [`Now`]: crate::driver::Now
//! [`MonotonicTime`]: crate::driver::MonotonicTime
//! [`Transmit`]: crate::driver::Transmit
//! [`Action`]: crate::driver::Action
//! [`Action::Transmit`]: crate::driver::Action::Transmit
//! [`Action::Input`]: crate::driver::Action::Input
//! [`Action::Wait`]: crate::driver::Action::Wait
//! [`Action::Close`]: crate::driver::Action::Close
//! [`Action::Repoll`]: crate::driver::Action::Repoll
//! [`Transmit::written`]: crate::driver::Transmit::written
//! [`Read::received`]: crate::driver::Read::received
//! [`EndReason`]: crate::driver::EndReason
//! [`EndReason::Shutdown`]: crate::driver::EndReason::Shutdown
//! [`Session`]: crate::master::Session
//! [`outstation::Session`]: crate::outstation::Session

pub use phys::*;
pub use token::*;

pub use crate::link::error::*;
pub use crate::link::parser::*;
pub use crate::transport::writer::*;
pub use crate::util::clock::*;
pub use crate::util::end::*;

mod phys;
pub(crate) mod token;
