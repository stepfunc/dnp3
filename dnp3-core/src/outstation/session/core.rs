// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use alloc::vec::Vec;
use core::future::Future;

#[cfg(test)]
use super::state::ConfirmWaitInfo;
use super::state::KeepAlive;
use super::station::Station;
use crate::decode::DecodeLevel;
use crate::driver::token::{self, Action, Core, CoreOps, Input, PollOutcome};
use crate::fmt::Span;
use crate::link::header::Destination;
use crate::link::layer::Local;
use crate::link::{EndpointAddress, LinkRole};
use crate::outstation::config::{ChannelConfig, OutstationTransport};
use crate::outstation::database::DatabaseAccess;
use crate::outstation::setup::OutstationSetup;
use crate::outstation::traits::OutstationApplication;
use crate::transport::reader::Stack;
#[cfg(test)]
use crate::transport::writer::Transmission;
use crate::transport::TransportData;
use crate::util::clock::{MonotonicTime, Now};

/// Sans-I/O DNP3 outstation channel: one or more outstations, each with its own link address,
/// application-layer protocol state machine, database and application, sharing the transport and
/// link layers of one connection.
///
/// It has no clock: your I/O code passes the time into each call.
///
/// The outstations are fixed when the channel is built: to change them, build a new channel. Each
/// answers the requests sent to its address, a broadcast goes to every outstation in the order
/// they were added, and the channel serves one master at a time, which sends one request at a time
/// to one of them. The outstations take turns: a transmission one has started goes first, then
/// the input read so far, then the timers of each outstation in the order they were added. The
/// application callbacks of all of them run one at a time, so while one runs, nothing is sent or
/// read for any.
///
/// It communicates in sessions: [`Self::begin_session`], when a connection is up, returns the
/// [`Session`] that runs the channel until it's dropped, when the connection is gone. Between
/// sessions, and before the first, nothing is sent or read, while [`Self::manage`] still reaches
/// the databases and the decode level.
///
/// Dropping the future of [`Input::handle`] while it awaits a callback leaves the core to recover
/// at its next poll, which logs a warning, resets the session's protocol state of the outstation
/// whose callback was cut off and re-arms its database, but doesn't reset the stack: input it
/// already received survives, and a later poll hands it over. A broadcast whose future was dropped
/// doesn't reach the outstations after the one whose callback was cut off. I/O code that wants
/// that input gone drops the session.
/// The master's core drops its task in progress instead.
pub struct Outstation<A: OutstationApplication, D: DatabaseAccess> {
    stack: Stack,
    stations: Vec<Station<A, D>>,
    keep_alive: KeepAlive,
    /// the span reads and link processing log in: none of the core's own, since a frame's
    /// outstation is known only once it's processed
    span: Span,
}

impl<A: OutstationApplication, D: DatabaseAccess> core::fmt::Debug for Outstation<A, D> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Outstation").finish_non_exhaustive()
    }
}

impl<A: OutstationApplication, D: DatabaseAccess> Outstation<A, D> {
    /// A channel with `channel`'s settings and the outstations of `setup`, reaching its master
    /// over `transport`, whose timers start at `now`, logging nothing until
    /// [`Management::set_decode_level`]
    ///
    /// A channel of no outstations answers nothing and sends nothing.
    ///
    /// It reads each database once, for the limit on the headers a READ selects, so build it
    /// outside any transaction that holds a shared database's access.
    pub fn new(
        channel: &ChannelConfig,
        setup: OutstationSetup<A, D>,
        transport: OutstationTransport,
        now: MonotonicTime,
    ) -> Self {
        let (receive, remote) = transport.into_parts();
        let setups = setup.into_stations();
        let locals: Vec<Local> = setups
            .iter()
            .map(|x| Local {
                address: x.config.outstation_address,
                self_address: x.config.respond_to_self_address,
            })
            .collect();
        let first = locals.first().map(|x| x.address);
        let stations = setups
            .into_iter()
            .map(|x| Station::new(&x.config, remote, x.database, x.application, now))
            .collect();
        Self {
            stack: Stack::new(
                receive,
                LinkRole::Outstation,
                &locals,
                channel.rx_buffer_size.value(),
            ),
            stations,
            keep_alive: KeepAlive::new(channel.keep_alive, first, now),
            span: Span::none(),
        }
    }

    /// Manage the outstations' databases and the decode level
    pub fn manage(&mut self) -> Management<'_, A, D> {
        Management { outstation: self }
    }

    /// Start a communication session with `master`, or each outstation's configured master if
    /// `None`, once a connection is up, returning the session that runs the channel until it's
    /// dropped. The master is the link address each outstation accepts requests from (unless it
    /// responds to any master) and sends unsolicited responses and link status requests to.
    ///
    /// The session starts with nothing staged or received and the transport sequence starting
    /// over. Each outstation logs in a span of its address, created here in the caller's span.
    /// The session doesn't touch the databases: the end of the last session re-armed them, and
    /// taking their locks here would make a session start wait behind an application's
    /// transaction.
    pub fn begin_session(&mut self, master: Option<EndpointAddress>) -> Session<'_, A, D> {
        for station in self.stations.iter_mut() {
            station.begin_session(master);
        }
        Session { outstation: self }
    }

    /// End the session of a dropped [`Session`]: forget each outstation's last request, a pending
    /// select and a deferred read, the transmission staged, even one whose bytes weren't all
    /// written, what was received and the reply to it, and the transport sequence, and re-arm
    /// every database, so events sent but not confirmed can be sent again in the next session
    // out of line: it's a loop over the stations, which inlining copies into the drop of every
    // driver future that holds a session
    #[inline(never)]
    fn end_session(&mut self) {
        self.stack.reset(None);
        for station in self.stations.iter_mut() {
            station.end_session();
        }
    }
}

/// The databases and decode level of an outstation channel, which outlive its sessions
///
/// [`Outstation::manage`] returns one between sessions and [`Session::manage`] during one.
pub struct Management<'a, A: OutstationApplication, D: DatabaseAccess> {
    outstation: &'a mut Outstation<A, D>,
}

impl<A: OutstationApplication, D: DatabaseAccess> Management<'_, A, D> {
    /// Log what is sent and received at `level` from now on
    pub fn set_decode_level(&mut self, level: DecodeLevel) {
        self.outstation.stack.set_level(level);
    }

    /// The database of the outstation at `address`, if the channel has one. A change made
    /// through it tells no one: during a session, the outstation sees it at its next poll
    pub fn database(&mut self, address: EndpointAddress) -> Option<&mut D> {
        self.outstation
            .stations
            .iter_mut()
            .find(|x| x.address() == address)
            .map(|x| x.database())
    }
}

/// An outstation channel's communication session, from [`Outstation::begin_session`] until it's
/// dropped
///
/// It runs the channel: [`Self::poll`] returns the tokens for its reads and writes, and
/// [`Self::manage`] reaches the databases and decode level meanwhile. Dropping it ends the
/// session: each outstation forgets the last request, a pending select and a deferred read, and
/// the transmission it staged, even one whose bytes weren't all written, and the channel forgets
/// what was received and the reply to it, and the transport sequence. Every database is re-armed,
/// so events sent but not confirmed can be sent again in the next session, to a read that asks for
/// them or unsolicited if their class is enabled. Each outstation keeps its unsolicited reporting
/// state (the enabled classes, whether its first unsolicited response was confirmed, its
/// sequence) and its restart indication, and the channel keeps its keep-alive timer.
/// The outstation has nothing to report when a session ends, so unlike the master's, its session
/// takes no reason.
#[must_use = "dropping a session ends it"]
pub struct Session<'a, A: OutstationApplication, D: DatabaseAccess> {
    outstation: &'a mut Outstation<A, D>,
}

impl<A: OutstationApplication, D: DatabaseAccess> Drop for Session<'_, A, D> {
    fn drop(&mut self) {
        self.outstation.end_session();
    }
}

impl<A: OutstationApplication, D: DatabaseAccess> Session<'_, A, D> {
    /// Run the channel's pending work at `now` and return the one thing to do next: write,
    /// handle input, read, or end the session. See the [module documentation](crate::driver) for
    /// what your I/O code does with each.
    ///
    /// A link-layer reply the channel owes goes on the wire before anything else: while one
    /// waits, a poll offers it and runs nothing. A transmission that an outstation has started
    /// offers its next bytes, or the same bytes again if they weren't written, next. Otherwise the
    /// channel processes the frames read so far and hands over the input they complete before any
    /// timer runs. It judges that input against the time of the call that processes it: the core
    /// records no arrival time for what was read. Then it runs each outstation's timers, in the
    /// order they were added, until one has something to send.
    ///
    /// What an outstation does logs in the span of its address, or within it the span of the
    /// confirm it awaits, if any. The outstation keeps that span, and brings it in step with the
    /// awaited confirm whenever the core works for it: a wait that a write begins or that input
    /// ends changes it the next time, so a confirm wait has one span.
    pub fn poll(&mut self, now: Now) -> Action<'_, Outstation<A, D>> {
        token::poll(self.outstation, now)
    }

    /// Manage the outstations' databases and the decode level during the session
    pub fn manage(&mut self) -> Management<'_, A, D> {
        self.outstation.manage()
    }
}

/// What tests look at inside the channel a session runs
#[cfg(test)]
impl<A: OutstationApplication, D: DatabaseAccess> Session<'_, A, D> {
    /// The confirm the outstation at `address` waits for, if any
    pub(super) fn confirm_wait_info(&self, address: EndpointAddress) -> Option<ConfirmWaitInfo> {
        self.outstation
            .stations
            .iter()
            .find(|x| x.address() == address)
            .and_then(|x| x.confirm_wait_info())
    }

    /// Where the staged transmission has got, if one is staged, and the transport sequence number
    /// the next frame it formats takes
    pub(super) fn formatting(&self) -> (Option<Transmission>, u8) {
        (
            self.outstation
                .stations
                .iter()
                .find_map(|x| x.transmission()),
            self.outstation.stack.next_seq(),
        )
    }
}

impl<A: OutstationApplication, D: DatabaseAccess> core::fmt::Debug for Session<'_, A, D> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Session").finish_non_exhaustive()
    }
}

impl<A: OutstationApplication, D: DatabaseAccess> core::fmt::Debug for Management<'_, A, D> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Management").finish_non_exhaustive()
    }
}

impl<A: OutstationApplication, D: DatabaseAccess> CoreOps for Outstation<A, D> {
    fn stack(&self) -> &Stack {
        &self.stack
    }

    fn parts(&mut self) -> (&mut Stack, &Span) {
        (&mut self.stack, &self.span)
    }

    /// After the last bytes of a transmission, commit it, which arms the timers that start when a
    /// response is sent
    fn frame_written(&mut self, now: Now) -> bool {
        let Self {
            stations,
            keep_alive,
            ..
        } = self;
        // a station with nothing staged ignores it
        stations
            .iter_mut()
            .any(|x| x.written(keep_alive, now.monotonic))
    }

    fn enter(&mut self, now: Now) {
        for station in self.stations.iter_mut() {
            station.enter(now.monotonic);
        }
    }

    /// The next frame of a transmission an outstation started; or have the receive side process
    /// the frames read so far; or run each outstation's timers in the order they were added
    /// until one stages something, offering its first frame; or wait until the earliest deadline
    fn run(&mut self) -> PollOutcome {
        let Self {
            stack,
            stations,
            keep_alive,
            ..
        } = self;
        // input is handed over, and the timers run, only while no transmission is staged, so at
        // most one station has one
        for station in stations.iter_mut() {
            if let Some(outcome) = station.offer_staged(stack) {
                return outcome;
            }
        }
        if let Some(outcome) = PollOutcome::received(stack) {
            return outcome;
        }
        for station in stations.iter_mut() {
            if let Some(outcome) = station.run_timers(stack, keep_alive) {
                return outcome;
            }
        }
        let deadline = stations.iter().filter_map(|x| x.deadline(keep_alive)).min();
        PollOutcome::Wait(deadline)
    }
}

impl<A: OutstationApplication, D: DatabaseAccess> Core for Outstation<A, D> {}

impl<'a, A: OutstationApplication, D: DatabaseAccess> Input<'a, Outstation<A, D>> {
    /// Process the input that arrived at `now`, staging any response to be returned by the next
    /// [`Session::poll`]. Input comes only out of a poll, which hands it over only during a
    /// session, once nothing is staged.
    ///
    /// A fragment goes to the outstation it was sent to, in that outstation's span, and a
    /// broadcast to every outstation in turn, in the order they were added. A link-layer message
    /// from the master only restarts the keep-alive timer.
    ///
    /// The input is taken when the future is first polled, so dropping the future before then
    /// leaves it ready. Dropping it mid-await leaves the outstation whose callback was running in
    /// flight, so the next `poll` recovers it, as [`Outstation`] describes.
    ///
    /// The core takes `now` when this is called, not when the future is first polled. It's not an
    /// `async fn`, which would keep `now` in its future for as long as it runs.
    pub fn handle(self, now: Now) -> impl Future<Output = ()> + 'a {
        let core = self.into_core();
        core.enter(now);
        let Outstation {
            stack,
            stations,
            keep_alive,
            ..
        } = core;
        let level = stack.level().application;
        let now = now.monotonic;
        async move {
            let fragment = match stack.receiver().pop() {
                None => return,
                Some(TransportData::LinkLayerMessage(_)) => {
                    keep_alive.on_activity(now);
                    return;
                }
                Some(TransportData::Fragment(fragment)) => fragment,
            };
            let recipients = match fragment.info.destination {
                Destination::Broadcast(_) => stations.as_mut_slice(),
                Destination::Station(address) => {
                    match stations.iter_mut().find(|x| x.address() == address) {
                        Some(station) => core::slice::from_mut(station),
                        // the link layer passes up only frames to a station of the channel
                        None => &mut [],
                    }
                }
            };
            // one place awaits a station's input, so its future is built once
            for station in recipients {
                station.input(keep_alive, &fragment, level).await;
            }
        }
    }
}
