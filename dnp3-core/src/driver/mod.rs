// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Running a master or outstation on your own I/O: the tokens for its reads and writes, the time,
//! and why a session ends
//!
//! Call `begin_session` on your [`Master`](crate::master::Master) or
//! [`Outstation`](crate::outstation::Outstation), then `poll(now)` on the session it returns. In the
//! resulting [`Output<'_, C>`](crate::driver::Output), `C` is that [`Core`](crate::driver::Core):
//! the transmit and receive tokens borrow it through the session, so while a token holds the borrow
//! you can use its operations and the compiler prevents another poll. Both cores use the same token
//! types.
//!
//! Your I/O code passes the time into every call that can act on it: a [`Now`] to `poll`, to an
//! input's `handle` and to [`Transmit::written`], and a [`MonotonicTime`] to the master's other
//! calls. Only the master's `poll` and its input's `handle` read a [`Now`]'s wall time, for a time
//! sync. The session's `poll` returns an [`Output`]:
//!
//! - On [`Output::Transmit`] it writes the bytes of one frame and calls [`Transmit::written`].
//! - On [`Output::Wait`] it steps the [`Receive`] token with [`Receive::step`] until the deadline:
//!   it writes the link-layer replies the core owes, reads into the space the core lends, and hands
//!   the core the input that is ready, whose callbacks run in the future the core's `handle`
//!   returns. A malformed frame the core is configured to close on ends the receive side with
//!   [`ReceiveStep::Close`].
//! - On [`Output::Repoll`], which only the master returns, at the boundary of a piece of its work
//!   with nothing to send or wait for, the I/O loop may take the requests its handles queued,
//!   then polls again.
//!
//! Two kinds of bytes go out. A [`Transmit`] carries what the core initiates: its application
//! layer's responses or requests, cut into frames by its transport layer, and the link status
//! requests it sends to check the link, formatted once and offered a frame at a time. Writing the
//! last frame starts the timers that follow it, so [`Transmit::written`] takes the time. A
//! [`Reply`] carries what the core's link layer owes in answer to a frame just read: the ACK to a
//! link reset or to confirmed user data, or the answer to a link status request. It goes on the
//! wire before anything the core initiates, and before the input that frame carried is handed
//! over, so it comes out of the receive side, and [`Reply::written`] takes no time. A reply whose
//! token is dropped unwritten stays owed: the next poll offers it as a [`Transmit`], ahead of
//! anything staged, which isn't formatted until the reply is written.
//!
//! Each token borrows the core, so the steps can only be taken in the order the core hands them
//! out. A [`Transmit`] or a [`Reply`] offers the same bytes until its `written` is called, and
//! dropping a token changes nothing: the next poll offers the same bytes, and the receive side
//! keeps what it read. The one exception is a master's transmission whose association is removed,
//! which the removal drops.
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
//! [`Reply`]: crate::driver::Reply
//! [`Reply::written`]: crate::driver::Reply::written
//! [`Output`]: crate::driver::Output
//! [`Output::Transmit`]: crate::driver::Output::Transmit
//! [`Output::Wait`]: crate::driver::Output::Wait
//! [`Output::Repoll`]: crate::driver::Output::Repoll
//! [`Transmit::written`]: crate::driver::Transmit::written
//! [`Receive`]: crate::driver::Receive
//! [`Receive::step`]: crate::driver::Receive::step
//! [`ReceiveStep::Close`]: crate::driver::ReceiveStep::Close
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
