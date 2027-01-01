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
//! offers, and runs the callbacks it has ready. This page is the guide to writing that code, on a
//! blocking thread, an async executor or bare metal.
//!
//! Two complete programs come with the crate. Each runs on a blocking TCP socket and uses
//! only the standard library: [`blocking_outstation.rs`] and [`blocking_master.rs`].
//!
//! # The loop
//!
//! When a connection is up, call `begin_session` on your [`Master`] or [`Outstation`]. Then call
//! `poll(now)` on the session it returns, in a loop. Each poll returns an [`Action`], the one
//! thing for your I/O code to do before it polls again. The loop keeps nothing between two polls.
//!
//! Here is the whole loop of an outstation on a stream, written against a small trait that stands
//! for your platform:
//!
//! ```
//! use core::num::NonZeroUsize;
//!
//! use dnp3_core::driver::{Action, LinkFault, MonotonicTime, Now, PhysAddr};
//! use dnp3_core::outstation::database::DatabaseAccess;
//! use dnp3_core::outstation::{OutstationApplication, Session};
//!
//! /// What the loop needs from your platform
//! trait Platform {
//!     /// A write or a read that failed
//!     type Error;
//!
//!     /// The time on a clock that never goes backwards
//!     fn now(&self) -> Now;
//!
//!     /// Write all of `bytes`
//!     async fn write(&mut self, bytes: &[u8]) -> Result<(), Self::Error>;
//!
//!     /// Read into `space` until bytes arrive, `deadline` passes or something else needs the
//!     /// outstation, whichever comes first. A deadline that has passed already returns at once
//!     async fn read(
//!         &mut self,
//!         space: &mut [u8],
//!         deadline: Option<MonotonicTime>,
//!     ) -> Result<ReadEnd, Self::Error>;
//! }
//!
//! /// How a read ended
//! enum ReadEnd {
//!     /// This many bytes were read
//!     Bytes(NonZeroUsize),
//!     /// The deadline passed, or something else needs the outstation
//!     Woken,
//!     /// The peer closed the connection: on a stream, a read of no bytes
//!     Closed,
//! }
//!
//! /// Why a session stopped
//! enum Stopped<E> {
//!     /// The peer closed the connection
//!     Closed,
//!     /// A frame was malformed
//!     Link(LinkFault),
//!     /// A write or a read failed
//!     Io(E),
//! }
//!
//! /// Run `session` until something stops it. Dropping the session ends it
//! async fn run<A, D, P>(
//!     mut session: Session<'_, A, D>,
//!     io: &mut P,
//! ) -> Result<!, Stopped<P::Error>>
//! where
//!     A: OutstationApplication,
//!     D: DatabaseAccess,
//!     P: Platform,
//! {
//!     loop {
//!         match session.poll(io.now()) {
//!             Action::Transmit { tx, .. } => {
//!                 io.write(tx.chunk().bytes()).await.map_err(Stopped::Io)?;
//!                 tx.written(io.now());
//!             }
//!             Action::Input { input, .. } => input.handle(io.now()).await,
//!             Action::Wait { mut read, deadline, .. } => {
//!                 match io.read(read.space(), deadline).await.map_err(Stopped::Io)? {
//!                     ReadEnd::Bytes(count) => read.received(count.get(), PhysAddr::NONE),
//!                     // the next poll runs what is due, or sees what changed
//!                     ReadEnd::Woken => {}
//!                     ReadEnd::Closed => return Err(Stopped::Closed),
//!                 }
//!             }
//!             Action::Close { fault, .. } => return Err(Stopped::Link(fault)),
//!         }
//!     }
//! }
//! ```
//!
//! A master's loop has the same four arms over a master's [`Session`]. It also passes the wall
//! time, takes requests where it waits, and ends its session with a reason.
//!
//! In [`Action<'_, C>`](Action), `C` is the [`Core`] polled. Each token borrows it, so the
//! compiler prevents another poll while you hold one. Both cores use the same tokens, so a helper
//! that writes a [`Transmit`] or fills a [`Read`] can be generic over `C: Core`.
//!
//! # The four actions
//!
//! Dropping a token changes nothing: the next poll offers the same bytes or input, and what was
//! read stays buffered.
//!
//! ## Transmit: write the bytes
//!
//! [`Action::Transmit`] carries a [`Transmit`]. Its [`chunk`](Transmit::chunk) is the bytes to
//! write and where they go. Write all of them, then call [`Transmit::written`] with the time.
//!
//! - On a stream, [`Chunk::destination`] is [`PhysAddr::NONE`]. It matters on [UDP](#udp).
//! - A transmission of several frames offers one frame per poll. Poll again after
//!   [`Transmit::written`] for the next.
//! - Race a write only against a request to stop. A write cut short leaves part of a frame on
//!   the wire, so end the connection after one.
//! - The core puts no limit on how long a write takes. A write timeout is yours to add.
//! - Removing the association a master's transmission is for drops the transmission. Finish a
//!   partly written frame, or end the connection, before removing its association.
//!
//! ## Input: run the callbacks that can wait
//!
//! [`Action::Input`] carries an [`Input`]: a fragment or a link-layer message is ready for the
//! core. Call the input's `handle` with the time, and run the future it returns to completion.
//! That future runs the application's callbacks that can suspend, such as a master's
//! [`ReadHandler::end_fragment`] or an outstation's [`OutstationApplication::operate_crob`].
//!
//! - Never race the future. Dropping it partway loses the input and cuts the callbacks off. A
//!   request to stop waits until it finishes.
//! - Nothing is read or written and no timer runs until the callbacks return, so keep them short.
//! - On a blocking thread or bare metal, enable the `blocking` feature, as the examples do. The
//!   callbacks and `handle` are plain functions then, so there is nothing to await. In a program
//!   that can't enable it, because another crate needs the async callbacks, the future is ready the
//!   first time it's polled if no callback waits: poll it once with a waker that does nothing.
//!
//! Callbacks that don't suspend, and a master's completion sinks, can run inside any call into a
//! core, not only `handle`. Don't hold a lock they take across any call into a core.
//!
//! ## Wait: read until something happens
//!
//! [`Action::Wait`] carries a [`Read`] and a deadline: the core has nothing to write or handle
//! now. Read into the [`space`](Read::space) the token lends until the first of these, then poll
//! again:
//!
//! - Bytes arrive. Report them with [`Read::received`]: how many, and where they came from,
//!   which on a stream is [`PhysAddr::NONE`].
//! - The deadline passes. If there is none, the core has nothing scheduled.
//! - Something of your own needs the core: a request to queue, a changed database, a request to
//!   stop.
//!
//! This is the one action to race freely, and the only place the loop needs to look for what its
//! application asks of the core. Dropping the [`Read`] loses nothing, but your own read must be
//! safe to cancel: bytes it took off a stream and didn't report are lost. A wakeup must not be
//! lost either: a database change between a poll and the start of the wait still has to end it.
//!
//! The deadline can be due already: then poll again at once. Report bytes and poll promptly,
//! since the core judges them against the time passed to the call that processes them.
//!
//! On a stream, a read of no bytes means the peer closed the connection: end the session.
//!
//! ## Close: end the session
//!
//! [`Action::Close`] carries the [`LinkFault`] that ends the session: end it, and close the
//! connection. A malformed frame is such a fault only with [`LinkErrorMode::Close`]; with
//! [`LinkErrorMode::Discard`] the core skips the malformed bytes.
//!
//! # Time
//!
//! A core has no clock. A [`MonotonicTime`] is the time elapsed on a clock that never goes
//! backwards, counted from whenever you choose, such as power-up. The deadline of an
//! [`Action::Wait`] is on the same clock.
//!
//! A [`Now`] is one reading of the clock: the monotonic time and, if your platform has one, the
//! wall time as a [`Timestamp`]. Read the clock again for each call that takes one. Only a master
//! uses the wall time, to synchronize an outstation's time; an outstation's loop passes `None`. A
//! master without one can supply it from [`MasterApplication::current_time`].
//!
//! # Sessions
//!
//! A core outlives its connections. Each connection is one session, which begins when the
//! connection is up and ends when it's gone. Between sessions a core sends, reads and schedules
//! nothing.
//!
//! **Beginning.** Call [`Master::begin_session`] or [`Outstation::begin_session`]. Pass `None`
//! unless you need what the argument offers: for a master, the [`LinkIdentity`] a server read
//! from a connection's first link header; for an outstation, the master every outstation of the
//! channel answers in this session, if not its configured one.
//!
//! **Ending.** Call a master's [`Session::end`] with the [`EndReason`] the connection is gone
//! for. It fails the requests whose outcome is still pending, and hands the master back for the
//! next session. End an outstation's session by dropping the [`outstation::Session`].
//!
//! Ending a session forgets what belongs to the connection, such as bytes read and a frame
//! staged to send, and a master runs each association's startup again in the next one. What
//! belongs to the peer survives: a master's associations and polls, and an outstation's database
//! and unsolicited state. Events sent but not confirmed can be sent again.
//!
//! # Requests, the database and management
//!
//! Everything else your application asks of a core needs `&mut` access to it, so it happens
//! between two polls. Where the loop waits, drop the [`Read`] first, then poll again.
//!
//! - **A master's requests**, such as [`UserRequest::read`] or [`UserRequest::operate`], go to
//!   [`Session::request`]. Each reports its result once, to a sink of the family you choose with the
//!   master's [`Completions`] parameter (a file read reports to its [`FileReader`]). A refused
//!   request has already been reported to its sink, so the returned error is only for a log.
//!   Between sessions, [`UserRequest::fail`] a request with the error from [`Master::refusal`].
//! - **A master's associations and polls** are managed through [`Session::manage`] during a
//!   session and [`Master::manage`] between sessions.
//! - **An outstation's database** is reached through [`outstation::Session::manage`] during a
//!   session and [`Outstation::manage`] between sessions, or through your own
//!   [`DatabaseAccess`]. The outstation isn't told of a change: end the wait and poll, so new
//!   events go out.
//! - **The decode level** of either role is set through the same `manage` calls.
//!
//! Here is a request crossing a wait, in one step of a master's loop. The step doesn't wait for
//! the result: the master completes it from a later step of the same loop, so a step that waited
//! would wait forever.
//!
//! ```
//! use core::num::NonZeroUsize;
//!
//! use dnp3_core::driver::{Action, MonotonicTime, Now, PhysAddr};
//! use dnp3_core::link::EndpointAddress;
//! use dnp3_core::master::{Completions, MasterApplication, Session, UserRequest};
//!
//! /// What ended a wait. A closed connection and a failed read are left out: see the loop above
//! enum Woken<A: MasterApplication, S: Completions> {
//!     /// This many bytes were read
//!     Bytes(NonZeroUsize),
//!     /// The deadline passed
//!     Deadline,
//!     /// The application made a request of the outstation at this address
//!     Request(EndpointAddress, UserRequest<A, S>),
//! }
//!
//! /// What this step needs from your platform
//! trait Platform<A: MasterApplication, S: Completions> {
//!     /// The time on a clock that never goes backwards, and the wall time
//!     fn now(&self) -> Now;
//!
//!     /// Read into `space` until bytes arrive, `deadline` passes or the application makes a
//!     /// request, whichever comes first
//!     async fn wait(&mut self, space: &mut [u8], deadline: Option<MonotonicTime>) -> Woken<A, S>;
//! }
//!
//! /// Poll `session` and do the one thing it returns
//! async fn step<A, S, P>(session: &mut Session<'_, A, S>, io: &mut P)
//! where
//!     A: MasterApplication,
//!     S: Completions,
//!     P: Platform<A, S>,
//! {
//!     match session.poll(io.now()) {
//!         Action::Wait { mut read, deadline, .. } => {
//!             match io.wait(read.space(), deadline).await {
//!                 Woken::Bytes(count) => read.received(count.get(), PhysAddr::NONE),
//!                 Woken::Deadline => {}
//!                 Woken::Request(address, request) => {
//!                     // giving up the read gives the session back
//!                     drop(read);
//!                     // a session that refuses the request has already completed it with why
//!                     let _refused = session.request(address, request);
//!                 }
//!             }
//!         }
//!         // the other three actions, as in the loop above
//!         _ => {}
//!     }
//! }
//! ```
//!
//! # UDP
//!
//! The loop is the same on a UDP socket. Build the core for it with [`Master::udp`], or with an
//! [`OutstationTransport`] from [`connected_udp`] or [`bound_udp`], and follow these rules:
//!
//! - Each read is one datagram. On an unconnected socket, report it to [`Read::received`] with
//!   its sender's address as the [`PhysAddr`]; on a connected one, with [`PhysAddr::NONE`].
//! - Send each chunk as one datagram to its [`Chunk::destination`].
//! - One session lasts as long as the socket is used.
//! - A master passes `None` to [`Master::begin_session`].
//! - Skip a datagram of no bytes.
//!
//! # What is left to your I/O code
//!
//! - **Connecting**: opening and closing the port or socket, listening, accepting, TLS.
//! - **Retrying**: when to connect again after a session ends.
//! - **Enabling and disabling**: to stop communicating, end the session and begin no other.
//! - **Write timeouts**: how long a write may take before the connection is given up.
//! - **Waking the loop**: ending a wait when the application queues a request, changes the
//!   database or asks to stop. A core notifies no one.
//! - **Sharing the executor**: a step whose callbacks are ready doesn't wait, so on a cooperative
//!   executor yield now and then.
//! - **Logging**: with the tracing or log feature, a core logs under targets that begin with
//!   `dnp3_core`. A [`DecodeLevel`] covers the link layer and up, not the raw bytes your loop
//!   moves.
//!
//! [`Master`]: crate::master::Master
//! [`Master::udp`]: crate::master::Master::udp
//! [`Master::begin_session`]: crate::master::Master::begin_session
//! [`Master::manage`]: crate::master::Master::manage
//! [`Master::refusal`]: crate::master::Master::refusal
//! [`Session`]: crate::master::Session
//! [`Session::end`]: crate::master::Session::end
//! [`Session::request`]: crate::master::Session::request
//! [`Session::manage`]: crate::master::Session::manage
//! [`UserRequest::read`]: crate::master::UserRequest::read
//! [`UserRequest::operate`]: crate::master::UserRequest::operate
//! [`UserRequest::fail`]: crate::master::UserRequest::fail
//! [`Completions`]: crate::master::Completions
//! [`FileReader`]: crate::master::FileReader
//! [`MasterApplication::current_time`]: crate::master::MasterApplication::current_time
//! [`ReadHandler::end_fragment`]: crate::master::ReadHandler::end_fragment
//! [`Outstation`]: crate::outstation::Outstation
//! [`Outstation::begin_session`]: crate::outstation::Outstation::begin_session
//! [`Outstation::manage`]: crate::outstation::Outstation::manage
//! [`outstation::Session`]: crate::outstation::Session
//! [`outstation::Session::manage`]: crate::outstation::Session::manage
//! [`OutstationApplication::operate_crob`]: crate::outstation::OutstationApplication::operate_crob
//! [`OutstationTransport`]: crate::outstation::OutstationTransport
//! [`connected_udp`]: crate::outstation::OutstationTransport::connected_udp
//! [`bound_udp`]: crate::outstation::OutstationTransport::bound_udp
//! [`DatabaseAccess`]: crate::outstation::database::DatabaseAccess
//! [`Timestamp`]: crate::app::Timestamp
//! [`DecodeLevel`]: crate::decode::DecodeLevel
//! [`LinkErrorMode::Close`]: crate::link::LinkErrorMode::Close
//! [`LinkErrorMode::Discard`]: crate::link::LinkErrorMode::Discard
// the examples as the published crate has them, in the release these docs are built from
#![doc = concat!(
    "[`blocking_outstation.rs`]: https://docs.rs/crate/dnp3-core/",
    env!("CARGO_PKG_VERSION"),
    "/source/examples/blocking_outstation.rs\n",
    "[`blocking_master.rs`]: https://docs.rs/crate/dnp3-core/",
    env!("CARGO_PKG_VERSION"),
    "/source/examples/blocking_master.rs",
)]

pub use phys::*;
pub use token::*;

pub use crate::link::error::*;
pub use crate::link::parser::*;
pub use crate::transport::writer::*;
pub use crate::util::clock::*;
pub use crate::util::end::*;

mod phys;
pub(crate) mod token;
