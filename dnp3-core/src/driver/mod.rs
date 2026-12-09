// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Running a master or outstation on your own I/O: the tokens for its reads and writes, the time,
//! and why a session ends
//!
//! A [`Master`] or an [`Outstation`] is a whole protocol stack that does no I/O, reads no clock
//! and spawns nothing. Your I/O code gives it the time and the bytes it read, writes the bytes it
//! offers, and runs the callbacks it has ready. This page is the guide to writing that code,
//! whether it's a loop on a blocking thread, a task on an async executor such as Embassy, or the
//! main loop of bare-metal firmware. The `dnp3` crate runs both roles on Tokio through the same
//! calls.
//!
//! Two complete programs are in the crate's `examples` directory. Each runs on a blocking TCP
//! socket and uses nothing but `std`: `blocking_outstation.rs` and `blocking_master.rs`.
//!
//! # The loop
//!
//! When a connection is up, call `begin_session` on your [`Master`] or [`Outstation`]. Then call
//! `poll(now)` on the session it returns, in a loop. Each poll returns an [`Action`], the one
//! thing for your I/O code to do before it polls again. The loop keeps nothing between two polls.
//!
//! Here is the whole loop of an outstation, written against a small trait that stands for your
//! platform:
//!
//! ```
//! use dnp3_core::driver::{Action, LinkFault, MonotonicTime, Now, PhysAddr};
//! use dnp3_core::outstation::database::DatabaseAccess;
//! use dnp3_core::outstation::{OutstationApplication, Session};
//!
//! /// What the loop needs from your platform
//! trait Platform {
//!     /// Why a session stops: a failed write or read, a closed connection, a malformed frame
//!     type Error: From<LinkFault>;
//!
//!     /// The time on a clock that never goes backwards
//!     fn now(&self) -> Now;
//!
//!     /// Write all of `bytes`
//!     async fn write(&mut self, bytes: &[u8]) -> Result<(), Self::Error>;
//!
//!     /// Read into `space` until bytes arrive, returning how many, or until `deadline` passes
//!     /// or something else needs the outstation, returning 0. A deadline that has passed
//!     /// already returns at once
//!     async fn read(
//!         &mut self,
//!         space: &mut [u8],
//!         deadline: Option<MonotonicTime>,
//!     ) -> Result<usize, Self::Error>;
//! }
//!
//! /// Run `session` until an error stops it. Dropping the session ends it
//! async fn run<A, D, P>(mut session: Session<'_, A, D>, io: &mut P) -> Result<!, P::Error>
//! where
//!     A: OutstationApplication,
//!     D: DatabaseAccess,
//!     P: Platform,
//! {
//!     loop {
//!         match session.poll(io.now()) {
//!             Action::Transmit { tx, .. } => {
//!                 io.write(tx.chunk().bytes()).await?;
//!                 // the next poll offers the frame that follows, if there is one
//!                 drop(tx.written(io.now()));
//!             }
//!             Action::Input { input, .. } => input.handle(io.now()).await,
//!             Action::Wait { mut read, deadline, .. } => {
//!                 let count = io.read(read.space(), deadline).await?;
//!                 read.received(count, PhysAddr::NONE);
//!             }
//!             Action::Close { fault, .. } => return Err(fault.into()),
//!         }
//!     }
//! }
//! ```
//!
//! A master's loop has the same four arms, over the [`Session`] of a master. It differs in what
//! happens around them, described below: it passes the wall time, it takes requests where it
//! waits, and it ends its session with the reason the connection is gone.
//!
//! In [`Action<'_, C>`](Action), `C` is the [`Core`] polled. Each token borrows it through the
//! session, so while a token holds the borrow you can use its operations and the compiler
//! prevents another poll. Both cores use the same tokens, so a helper that writes what a
//! [`Transmit`] offers or fills the space of a [`Read`] can be generic over `C: Core`. Only the
//! handling of an [`Input`] belongs to each role.
//!
//! # The four actions
//!
//! ## Transmit: write the bytes
//!
//! [`Action::Transmit`] carries a [`Transmit`]. Its [`chunk`](Transmit::chunk) is the bytes to
//! write and where they go: a link-layer reply the core owes, or the next link frame of
//! something the core sends, such as a request or a response. Write all of them, then call
//! [`Transmit::written`] with the time.
//!
//! - The chunk is the same on every call until it's reported written.
//! - [`Chunk::destination`] is [`PhysAddr::NONE`] on a stream or a connected socket, which have
//!   one peer. On an unconnected UDP socket it's the address to send the bytes to.
//! - [`Transmit::written`] returns the token for the next frame of the same transmission, or
//!   `None` after its last frame and after a link-layer reply. Write that frame at once, or drop
//!   the token and poll: the poll offers the same frame.
//! - Race a write only against a request to stop. A write cut short leaves part of a frame on
//!   the wire, so end the connection after one. Anything else waits for the write, or is handled
//!   without cancelling it.
//! - The core puts no limit on how long a write takes. None of its timers runs during a write,
//!   and the ones that follow a transmission, such as a response timeout, start when its last
//!   frame is reported written. A write timeout is your I/O code's to add, and a write it cuts
//!   short ends the connection like any other.
//!
//! ## Input: run the callbacks
//!
//! [`Action::Input`] carries an [`Input`]: a fragment or a link-layer message is ready for the
//! core. Call the input's `handle` with the time, and run the future it returns to completion.
//! That future is where the application's callbacks run: an outstation's
//! [`OutstationApplication`], and a master's [`ReadHandler`] and [`MasterApplication`]. It
//! stages what the core sends in answer, which the next poll offers.
//!
//! - Never race the future. Dropping it partway cuts the callbacks off: a master drops the task
//!   in progress without reporting it, and an outstation resets the session's protocol state at
//!   its next poll. A request to stop waits until the future finishes.
//! - The core takes the time when `handle` is called, not when the future is first polled.
//! - The future borrows the core, so nothing is read or written and no timer runs until the
//!   callbacks return. Keep them short.
//! - Some callbacks are `async`, so on an async executor they can wait. On a blocking thread or
//!   bare metal, where no callback waits, the future is ready the first time it's polled: poll
//!   it once with a waker that does nothing, as the examples do, and treat a pending future as a
//!   bug.
//!
//! ## Wait: read until something happens
//!
//! [`Action::Wait`] carries a [`Read`] and a deadline: the core has nothing to write or handle
//! now. Read into the [`space`](Read::space) the token lends until the first of these, then poll
//! again:
//!
//! - Bytes arrive. Report them with [`Read::received`]: how many, and where they came from. The
//!   source is [`PhysAddr::NONE`] on a stream or a connected socket. On an unconnected UDP
//!   socket it's the sender's address, and each read is one datagram.
//! - The deadline passes. If there is none, the core has nothing scheduled.
//! - Something of your own needs the core: a request to queue, a changed database, a request to
//!   stop.
//!
//! This is the one action to race freely. Dropping the read loses nothing: the bytes reported so
//! far stay buffered in the core.
//!
//! The deadline can be due already, as early as the time the core was polled at. The core then
//! has more to do once it's given the time again: a master returns one after a poll that ran the
//! application's callbacks, which took time the master hasn't seen. Poll again at once, without
//! waiting. The loop doesn't spin: a core that returns a due deadline has work for the next
//! poll, and once that work is done it waits for bytes or for a later time.
//!
//! Reporting a read of no bytes changes nothing. On a stream, a read of no bytes means that the
//! peer closed the connection, which is your I/O code's to notice: end the session.
//!
//! ## Close: end the session
//!
//! [`Action::Close`] carries the [`LinkFault`] that ends the session: end it, and close the
//! connection. A malformed frame is such a fault only when the link layer is configured with
//! [`LinkErrorMode::Close`]. With [`LinkErrorMode::Discard`], the core skips the malformed bytes
//! and goes on.
//!
//! # What the core decides
//!
//! The order in which things happen is the core's, which is why the loop keeps nothing between
//! two polls:
//!
//! - A link-layer reply the core owes in answer to a frame it read, such as the ACK to a link
//!   reset or to confirmed user data, or the answer to a link status request, goes on the wire
//!   before the input that frame carried and before anything the core initiates after it. While
//!   one is owed, a poll offers it and starts nothing else. A reply starts no timer.
//! - What was read is processed before the core's timers run, so a response or a confirm that
//!   was read in time isn't failed by a timeout that a late poll would notice first.
//! - What was read is processed, and its input handed over, only while no transmission is
//!   staged.
//! - A transmission is formatted once and offered a frame at a time, and a transmission that has
//!   started offers its next frame before anything else.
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
//! # Time
//!
//! A core has no clock. Your I/O code reads its own, and passes the time into every call that can
//! act on it.
//!
//! A [`MonotonicTime`] is the time elapsed on a clock that never goes backwards, counted from
//! whenever you choose, such as power-up: build one with [`MonotonicTime::from_elapsed`]. The
//! deadline of an [`Action::Wait`] is a time on the same clock, which
//! [`MonotonicTime::to_elapsed`] turns back into a duration to sleep against.
//!
//! A [`Now`] is one reading of the clock: the monotonic time and, if your platform has one, the
//! wall time as a [`Timestamp`]. `poll`, an input's `handle` and [`Transmit::written`] each take
//! one. Read the clock again for each call, since a write or a callback can take long. Only a
//! master reads the wall time, in `poll` and in its input's `handle`, and only to synchronize an
//! outstation's time. An outstation's loop passes `None`. A master gives the wall time to
//! [`MasterApplication::current_time`], which can supply one when the loop has none: a time
//! synchronization fails if neither does.
//!
//! The calls that set a core up take a [`MonotonicTime`], from which their timers start:
//! [`Outstation::new`], and adding an association or a poll to a master. Beginning and ending a
//! session take no time.
//!
//! # Sessions
//!
//! A core outlives its connections. Each connection is one session: it begins when the
//! connection is up and ends when the connection is gone. Only a session polls, so a core lends
//! its tokens only during one. Between sessions a core sends, reads and schedules nothing.
//!
//! **Beginning.** [`Master::begin_session`] and [`Outstation::begin_session`] start the
//! connection over: nothing is received yet, no reply is owed, and the transport sequence starts
//! again. A master runs each association's startup sequence again. Pass `None` to either, unless
//! you need what the argument offers. An outstation's names the master this session answers, if
//! it isn't the configured one. A master's is the [`LinkIdentity`] of a connection that a server
//! accepted and identified by the first link header it received, which the session then
//! processes as if it had read it.
//!
//! **Ending a master's session.** Call [`Session::end`] with the [`EndReason`] the connection is
//! gone for. It fails the task in progress and then the queued requests with that reason, and
//! hands the master back for the next session:
//!
//! - [`EndReason::Disconnected`]: the peer went away without an error, as when a read returns
//!   no bytes.
//! - [`EndReason::Io`]: a read or a write failed. With the `std` feature, an [`IoFault`] is
//!   built from a `std::io::ErrorKind`. Without it there is none to build, and a lost
//!   connection is `Disconnected`.
//! - [`EndReason::Link`]: the fault of an [`Action::Close`].
//! - [`EndReason::Disabled`]: your application turned communication off.
//! - [`EndReason::Shutdown`]: your application is stopping. Dropping the session without calling
//!   `end`, as when the future of an I/O loop is dropped, also ends it this way.
//!
//! **Ending an outstation's session.** Drop the [`outstation::Session`]. The outstation has
//! nothing to report, so it takes no reason.
//!
//! **What survives.** A master keeps its associations and their polls, whose deadlines and
//! demands carry over to the next session, and its decode level. An outstation keeps its
//! database and its decode level, and re-arms the database: events that were sent but not
//! confirmed are sent again in the next session. Neither keeps anything of the connection: what
//! was read and the reply to it are forgotten, and so is a transmission that was staged, even
//! one whose bytes weren't all written.
//!
//! # Requests, the database and management
//!
//! Everything else your application asks of a core goes through `&mut` access to it, so it
//! happens between two polls, when no token holds the borrow. Where the loop waits, drop the
//! [`Read`] first, then poll again afterwards: the poll takes what was asked for into account,
//! and returns the next thing to do.
//!
//! - **A master's requests**, such as [`Session::read`] or [`Session::operate`], are methods of
//!   its session. A request takes a sink that the master completes once, when the request ends. The
//!   sinks are a family you choose with the master's [`Completions`] parameter: channels on an
//!   async runtime, or cells that a loop looks at. A method that returns an error has already
//!   completed the sink with it. Between sessions there is no session to take a request:
//!   [`Master::refusal`] gives the error to complete it with.
//! - **A master's associations and polls** are added, removed and demanded through
//!   [`Session::manage`] during a session and [`Master::manage`] between sessions.
//! - **An outstation's database** is reached through [`outstation::Session::manage`] during a
//!   session and [`Outstation::manage`] between sessions, or shared with the application through
//!   your own [`DatabaseAccess`]. The outstation sees a change at its next poll, and isn't told
//!   of one: when the application changes the database, end the wait and poll, so new events go
//!   out.
//! - **The decode level** of either role, which says how much of what is sent and received is
//!   logged, is set through the same `manage` calls.
//!
//! # What is left to your I/O code
//!
//! A core knows nothing of where its bytes come from. These are yours to decide and to build:
//!
//! - **Connecting.** Opening the port or the socket, listening, accepting, TLS. A core never
//!   opens or closes anything: closing the connection after a session ends is yours too.
//! - **Retrying.** When to connect again after a session ends, and how long to wait between
//!   attempts.
//! - **Enabling and disabling.** To stop communicating, end the session and begin no other until
//!   your application says so.
//! - **Write timeouts.** How long a write may take before the connection is given up.
//! - **Waking the loop.** Ending a wait when the application queues a request, changes the
//!   database or asks to stop. A core notifies no one.
//! - **Sharing the executor.** A step whose callbacks are ready finishes without waiting on
//!   anything, so on a cooperative executor a loop that yields now and then leaves room for
//!   other tasks.
//! - **Logging.** A core logs through the [`tracing`](https://docs.rs/tracing) crate, under
//!   targets that begin with `dnp3_core`, and logs nothing unless your program installs a
//!   subscriber. The bytes your I/O code reads and writes are its own to log: a
//!   [`DecodeLevel`] covers the link layer and up.
//!
//! [`Master`]: crate::master::Master
//! [`Master::begin_session`]: crate::master::Master::begin_session
//! [`Master::manage`]: crate::master::Master::manage
//! [`Master::refusal`]: crate::master::Master::refusal
//! [`Session`]: crate::master::Session
//! [`Session::end`]: crate::master::Session::end
//! [`Session::read`]: crate::master::Session::read
//! [`Session::operate`]: crate::master::Session::operate
//! [`Session::manage`]: crate::master::Session::manage
//! [`Completions`]: crate::master::Completions
//! [`MasterApplication`]: crate::master::MasterApplication
//! [`MasterApplication::current_time`]: crate::master::MasterApplication::current_time
//! [`ReadHandler`]: crate::master::ReadHandler
//! [`Outstation`]: crate::outstation::Outstation
//! [`Outstation::new`]: crate::outstation::Outstation::new
//! [`Outstation::begin_session`]: crate::outstation::Outstation::begin_session
//! [`Outstation::manage`]: crate::outstation::Outstation::manage
//! [`outstation::Session`]: crate::outstation::Session
//! [`outstation::Session::manage`]: crate::outstation::Session::manage
//! [`OutstationApplication`]: crate::outstation::OutstationApplication
//! [`DatabaseAccess`]: crate::outstation::database::DatabaseAccess
//! [`Timestamp`]: crate::app::Timestamp
//! [`DecodeLevel`]: crate::decode::DecodeLevel
//! [`LinkErrorMode::Close`]: crate::link::LinkErrorMode::Close
//! [`LinkErrorMode::Discard`]: crate::link::LinkErrorMode::Discard

pub use phys::*;
pub use token::*;

pub use crate::link::error::*;
pub use crate::link::parser::*;
pub use crate::transport::writer::*;
pub use crate::util::clock::*;
pub use crate::util::end::*;

mod phys;
pub(crate) mod token;
