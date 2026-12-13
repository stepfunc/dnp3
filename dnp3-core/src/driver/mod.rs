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
//! Two complete programs come with the crate. Each runs on a blocking TCP socket and uses
//! nothing but `std`: [`blocking_outstation.rs`] and [`blocking_master.rs`].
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
//!                 // the next poll offers the frame that follows, if there is one
//!                 drop(tx.written(io.now()));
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
//! Three of the four carry a token. Dropping a token changes nothing: the next poll offers the
//! same bytes to write, hands over the same input, and keeps what was read.
//!
//! ## Transmit: write the bytes
//!
//! [`Action::Transmit`] carries a [`Transmit`]. Its [`chunk`](Transmit::chunk) is the bytes to
//! write and where they go: a link-layer reply the core owes, or the next link frame of
//! something the core sends, such as a request or a response. Write all of them, then call
//! [`Transmit::written`] with the time.
//!
//! - The chunk is the same on every call until it's reported written.
//! - On a stream there is one place to write to, and [`Chunk::destination`] is
//!   [`PhysAddr::NONE`]. It matters on [UDP](#udp).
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
//! - One thing besides `written` changes what a poll offers: removing the association a master's
//!   transmission is for drops the transmission. Finish bytes already partly written, or end the
//!   connection, before removing their association.
//!
//! ## Input: run the callbacks that can wait
//!
//! [`Action::Input`] carries an [`Input`]: a fragment or a link-layer message is ready for the
//! core. Call the input's `handle` with the time, and run the future it returns to completion.
//! The core processes the input there, and stages what it sends in answer, which the next poll
//! offers.
//!
//! `handle` is the one `async` entry into a core, so it's where the application's callbacks that
//! can suspend run, such as a master's [`ReadHandler::end_fragment`] or an outstation's
//! [`OutstationApplication::operate_crob`].
//!
//! - Never race the future. Once it has started, dropping it loses the input and cuts the
//!   callbacks off: a master drops the task in progress without reporting it, and an outstation
//!   whose callback was cut off resets the session's protocol state at the next poll. A request
//!   to stop waits until the future finishes.
//! - The core takes the time when `handle` is called, not when the future is first polled.
//! - The future borrows the core, so nothing is read or written and no timer runs until the
//!   callbacks return, for any of the outstations of a channel. Keep them short.
//! - On an async executor a callback can wait. On a blocking thread or bare metal, where no
//!   callback waits, the future is ready the first time it's polled: poll it once with a waker
//!   that does nothing, as the examples do, and treat a pending future as a bug.
//!
//! The callbacks that return at once aren't confined to `handle`. They can run inside any call
//! into a core: `poll`, [`Transmit::written`], `handle` and the end of a session. A master tells
//! its application that a task started or failed inside `poll`, and an outstation reports a
//! confirm timeout inside `poll` and the wait for a confirm inside `written`. A master completes
//! the sinks of its requests in the same calls. So don't hold a lock that a callback or a sink
//! takes across any call into a core.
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
//! application asks of the core: a request taken a step later than it could have been finds only
//! what the core did meanwhile. Dropping the [`Read`] loses nothing, since the bytes reported so
//! far stay buffered in the core. That covers the token, not your own read. A read that took
//! bytes off a stream and is cancelled before it reports them has lost them, so race a read that
//! is safe to cancel, or have your adapter keep what it consumed and report it at the next wait.
//! A wakeup must not be lost either: a database change that lands between a poll and the start
//! of the wait still has to end that wait.
//!
//! The deadline can be due already, as early as the time the core was polled at. The core then
//! has more to do once it's given the time again: poll again at once, without waiting.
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
//! two polls. A loop's author needs to know two things about it:
//!
//! - **What goes out comes first.** A link-layer reply the core owes in answer to a frame it
//!   read, such as the ACK to a link reset or the answer to a link status request, goes on the
//!   wire before the input that frame carried and before anything the core sends after it. A
//!   transmission that has started offers its next frame before anything else, and input is
//!   handed over only while no transmission is staged.
//! - **Bytes already reported are processed before the core's timers run.** A poll looks at
//!   what was read before it checks a timeout. But [`Read::received`] records no arrival time:
//!   the core judges what the bytes hold against the time passed to the call that processes
//!   them, `poll` or an input's `handle`. Report bytes and poll promptly, since an answer that
//!   arrived in time can be late by the time a slow loop hands it over.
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
//! you need what the argument offers. An outstation's names the master every outstation of the
//! channel answers in this session, if it isn't each one's configured master. A master's is the [`LinkIdentity`] of a connection that a server
//! accepted and identified by the first link header it received, which the session then
//! processes as if it had read it.
//!
//! **Ending a master's session.** Call [`Session::end`] with the [`EndReason`] the connection is
//! gone for. It fails the task in progress and then the queued requests with that reason, and
//! hands the master back for the next session. A task whose final response, or the fragment its
//! read handler aborted a read on, was processed, with only the confirm that response asked for
//! unsent, ends with what that response established instead. The reasons:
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
//! **Ending an outstation's session.** Drop the [`outstation::Session`]. The outstation channel
//! has nothing to report, so it takes no reason.
//!
//! **What a session's end forgets.** What belongs to the connection: the bytes read and the
//! reply owed to them, a transmission that was staged, even one whose bytes weren't all written,
//! and the transport sequence. A master also forgets how far each association's startup had got.
//! Each outstation of a channel also forgets the last request, which it would have recognized if
//! repeated, a select that awaited its operate, and a read it had deferred.
//!
//! **What survives.** The rest, which belongs to the peer and not to the connection:
//!
//! - A master keeps its associations and their polls, whose deadlines and demands carry over to
//!   the next session, and its decode level.
//! - Each outstation keeps its database. It also keeps the unsolicited classes its master
//!   enabled, whether its first, empty unsolicited response was confirmed, its unsolicited
//!   sequence number, and the restart indication until a master clears it. So a new session can
//!   begin with an unsolicited response for classes that were enabled in the one before. The
//!   channel keeps its decode level and its keep-alive timer.
//! - Ending an outstation channel's session re-arms every database. Events that were sent but not
//!   confirmed can be sent again: by a read that asks for them, or by unsolicited reporting if
//!   their class is enabled.
//!
//! # Requests, the database and management
//!
//! Everything else your application asks of a core goes through `&mut` access to it, so it
//! happens between two polls, when no token holds the borrow. Where the loop waits, drop the
//! [`Read`] first, then poll again afterwards: the poll takes what was asked for into account,
//! and returns the next thing to do.
//!
//! - **A master's requests**, such as [`Session::read`] or [`Session::operate`], are methods of
//!   its session. Each reports its result once to its recipient, when the request ends. For
//!   most that is a sink, of a family you choose with the master's [`Completions`] parameter:
//!   channels on an async runtime, or cells that a loop looks at. A file read reports to its
//!   [`FileReader`] instead. A request that the session refuses has already told its recipient
//!   why by the time the method returns the error, so don't report it a second time: the
//!   returned error is for a log. Between sessions there is no session to take a request:
//!   [`Master::refusal`] gives the error to complete it with.
//! - **A master's associations and polls** are added, removed and demanded through
//!   [`Session::manage`] during a session and [`Master::manage`] between sessions.
//! - **An outstation's database** is reached by its address through
//!   [`outstation::Session::manage`] during a session and [`Outstation::manage`] between
//!   sessions, or shared with the application through your own [`DatabaseAccess`]. The outstation sees a change at its next poll, and isn't told
//!   of one: when the application changes the database, end the wait and poll, so new events go
//!   out.
//! - **The decode level** of either role, which says how much of what is sent and received is
//!   logged, is set through the same `manage` calls.
//!
//! Here is a request crossing a wait, in one step of a master's loop. The request ends the wait,
//! the step gives up the read, queues the request and returns to `poll`. It doesn't wait for the
//! result: the master completes a request from a later step of this same loop, so a step that
//! waited for one would wait forever.
//!
//! ```
//! use core::num::NonZeroUsize;
//!
//! use dnp3_core::driver::{Action, MonotonicTime, Now, PhysAddr};
//! use dnp3_core::link::EndpointAddress;
//! use dnp3_core::master::{Completions, MasterApplication, ReadRequest, Session, TaskError};
//!
//! /// What ended a wait. A closed connection and a failed read are left out: see the loop above
//! enum Woken<S: Completions> {
//!     /// This many bytes were read
//!     Bytes(NonZeroUsize),
//!     /// The deadline passed
//!     Deadline,
//!     /// The application asked for a read, whose result goes to `done`
//!     Read {
//!         address: EndpointAddress,
//!         request: ReadRequest,
//!         done: S::Sink<Result<(), TaskError>>,
//!     },
//! }
//!
//! /// What this step needs from your platform
//! trait Platform<S: Completions> {
//!     /// The time on a clock that never goes backwards, and the wall time
//!     fn now(&self) -> Now;
//!
//!     /// Read into `space` until bytes arrive, `deadline` passes or the application asks for a
//!     /// read, whichever comes first
//!     async fn wait(&mut self, space: &mut [u8], deadline: Option<MonotonicTime>) -> Woken<S>;
//! }
//!
//! /// Poll `session` and do the one thing it returns
//! async fn step<A, S, P>(session: &mut Session<'_, A, S>, io: &mut P)
//! where
//!     A: MasterApplication,
//!     S: Completions,
//!     P: Platform<S>,
//! {
//!     match session.poll(io.now()) {
//!         Action::Wait { mut read, deadline, .. } => {
//!             match io.wait(read.space(), deadline).await {
//!                 Woken::Bytes(count) => read.received(count.get(), PhysAddr::NONE),
//!                 Woken::Deadline => {}
//!                 Woken::Read { address, request, done } => {
//!                     // giving up the read gives the session back
//!                     drop(read);
//!                     // a session that refuses the read has already completed `done` with why
//!                     let _refused = session.read(address, request, done);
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
//! - Each read is one datagram. On a socket that isn't connected to one peer, report it to
//!   [`Read::received`] with its sender's address as the [`PhysAddr`]. On a connected socket the
//!   source is [`PhysAddr::NONE`].
//! - Send each chunk as one datagram to its [`Chunk::destination`]: a reply goes to where the
//!   frame it answers came from, and what the core starts goes to the address it was configured
//!   with. On a connected socket the destination is [`PhysAddr::NONE`].
//! - A socket has no connection to lose, so one session lasts for as long as the socket is used.
//!   Keep it across datagrams.
//! - A master passes `None` to [`Master::begin_session`] and reports every datagram, the first
//!   included, through [`Read::received`].
//! - A datagram of no bytes isn't the end of anything. Skip it.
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
//! - **Logging.** With the crate's `tracing` feature on, a core logs through the
//!   [`tracing`](https://docs.rs/tracing) crate, under targets that begin with `dnp3_core`. With
//!   its `log` feature on instead, it logs through the [`log`](https://docs.rs/log) crate under
//!   the same targets, without the spans of `tracing`. Where the records go is up to what your
//!   program installs for that crate. The two features can't be enabled together, and with
//!   neither, every log statement compiles to nothing.
//!   The bytes your I/O code reads and writes are its own to log: a [`DecodeLevel`] covers the
//!   link layer and up.
//!
//! [`Master`]: crate::master::Master
//! [`Master::udp`]: crate::master::Master::udp
//! [`Master::begin_session`]: crate::master::Master::begin_session
//! [`Master::manage`]: crate::master::Master::manage
//! [`Master::refusal`]: crate::master::Master::refusal
//! [`Session`]: crate::master::Session
//! [`Session::end`]: crate::master::Session::end
//! [`Session::read`]: crate::master::Session::read
//! [`Session::operate`]: crate::master::Session::operate
//! [`Session::manage`]: crate::master::Session::manage
//! [`Completions`]: crate::master::Completions
//! [`FileReader`]: crate::master::FileReader
//! [`MasterApplication`]: crate::master::MasterApplication
//! [`MasterApplication::current_time`]: crate::master::MasterApplication::current_time
//! [`ReadHandler::end_fragment`]: crate::master::ReadHandler::end_fragment
//! [`Outstation`]: crate::outstation::Outstation
//! [`Outstation::new`]: crate::outstation::Outstation::new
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
