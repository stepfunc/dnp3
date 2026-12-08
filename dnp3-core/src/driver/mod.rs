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
//!   [`Transmit::written`]. It races the write only against a request to stop, and against the
//!   deadline the action carries, if any. A write cut short leaves part of a frame on the wire,
//!   so it ends the connection after one. Anything else waits for the write, or is handled
//!   without cancelling it.
//! - On [`Action::Input`] it runs the future the input's `handle` returns to completion, and
//!   never races it. The future runs the application's callbacks, and dropping it partway cuts
//!   them off: a master drops the task in progress without reporting it. A request to stop waits
//!   until the future finishes.
//! - On [`Action::Wait`] it reads into the space the token lends, until bytes arrive, the
//!   deadline passes if there is one, or something of its own needs the core. This is the one
//!   action to race freely: against bytes, the deadline, a request to queue, a request to stop or
//!   a changed database. Dropping the read loses nothing. It reports what it read with
//!   [`Read::received`]. The deadline can be due already: the core then has more to do once it's
//!   given the time again, so the loop polls again at once.
//! - On [`Action::Close`], a malformed frame the core is configured to close on, it ends the
//!   session.
//!
//! In [`Action<'_, C>`](crate::driver::Action), `C` is the [`Core`](crate::driver::Core) polled:
//! each token borrows it through the session, so while a token holds the borrow you can use its
//! operations and the compiler prevents another poll. Both cores use the same tokens.
//!
//! The loop keeps nothing between two polls, and the order in which things happen is the core's:
//!
//! - A link-layer reply the core owes in answer to a frame it read, such as the ACK to a link
//!   reset or to confirmed user data, or the answer to a link status request, goes on the wire
//!   before the input that frame carried and before anything the core initiates after it. While
//!   one is owed, a poll offers it and runs nothing else. A reply starts no timer.
//! - What was read is processed before the core's timers run, so a response or a confirm that
//!   was read in time isn't failed by a timeout that a late poll would notice first.
//! - What was read is processed, and its input handed over, only while no transmission is
//!   staged.
//! - A transmission is formatted once and offered a frame at a time, and a transmission that has
//!   started offers its next frame before anything else. Writing its last frame starts the timers
//!   that follow it, so [`Transmit::written`] takes the time.
//!
//! Dropping a token changes nothing: the next poll offers the same bytes to write, hands over the
//! same input, and keeps what was read. There are two exceptions. A master's transmission whose
//! association is removed is dropped by the removal. And the future an input's `handle` returns
//! isn't a token: once it has started, dropping it loses the input and cuts off the callbacks it
//! was running.
//!
//! What your I/O code brings to the core between two polls can come in any order: bytes, the
//! time, and whatever its application asks for, such as a request to queue or to stop. The loop
//! needs no rule about when it takes them. Where it waits is enough, with a request to stop
//! where it writes too, since every piece of the core's work ends in a write or a wait: a
//! request taken a step later than it could have been finds only what the core did meanwhile.
//!
//! Only a link-layer reply's [`Action::Transmit`] carries a deadline, and only while the core is
//! in a wait that has one: a master's for a response, an outstation's for a confirm, or, while
//! either is idle, when its next task or timer is due, if that is still ahead. A reply's write
//! holds up what is due then, so if it hasn't finished by then, end the connection. A reply
//! offered again after its token was dropped carries the deadline the core has then. No frame of
//! what the core initiates carries one, a master's confirm of an unsolicited response while it
//! awaits another response included: how long those writes may take is left to your I/O code.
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
