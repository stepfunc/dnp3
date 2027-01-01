// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use alloc::vec::Vec;
use core::future::Future;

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
use crate::util::clock::{MonotonicTime, Now};

/// Sans-I/O DNP3 outstation channel, whose outstations share one connection and each have their
/// own link address, database and application
///
/// It has no clock: your I/O code passes the time into each call.
///
/// The outstations are fixed when the channel is built. Each answers the requests sent to its
/// address, and a broadcast goes to every outstation in the order they were added. Their
/// application callbacks run one at a time, and while one runs, nothing is sent or read for any.
///
/// [`Self::begin_session`] returns the [`Session`] that runs the channel while a connection is
/// up. Between sessions, nothing is sent or read, and [`Self::manage`] still reaches the
/// databases and the decode level.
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

impl LinkRole {
    /// An outstation leaves the DIR bit clear, and a master may broadcast to it
    pub(crate) const OUTSTATION: Self = Self {
        dir_bit: false,
        accepts_broadcast: true,
    };
}

impl<A: OutstationApplication, D: DatabaseAccess> Outstation<A, D> {
    /// A channel with `channel`'s settings and the outstations of `setup`, reaching its master
    /// over `transport`, whose timers start at `now`
    ///
    /// It reads each database once, so build it outside any transaction that holds a shared
    /// database's access.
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
                address: x.config.session.outstation_address,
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
                LinkRole::OUTSTATION,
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

    /// Start a communication session once a connection is up, returning the session that runs
    /// the channel until it's dropped
    ///
    /// `master` is the link address the outstations accept requests from and send unsolicited
    /// responses to; `None` keeps each outstation's configured master address. Each outstation
    /// logs in a span of its address.
    pub fn begin_session(&mut self, master: Option<EndpointAddress>) -> Session<'_, A, D> {
        for station in self.stations.iter_mut() {
            station.begin_session(master);
        }
        Session { outstation: self }
    }

    /// End the session of a dropped [`Session`]: forget each outstation's protocol state, the
    /// transmission staged, even one whose bytes weren't all written, what was received and the
    /// reply to it, and the transport sequence, and re-arm every database, so events sent but not
    /// confirmed can be sent again in the next session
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

    /// The database of the outstation at `address`, if the channel has one
    ///
    /// During a session, the outstation sees a change made through it at its next poll.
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
/// [`Self::manage`] reaches the databases and decode level meanwhile.
///
/// Dropping it ends the session and forgets the requests and responses in progress, a pending
/// SELECT and a time recorded for a WRITE that hasn't come. Events sent but not confirmed can be
/// sent again in the next session. Each outstation keeps its unsolicited reporting state, such as
/// the classes the master enabled, and its restart indication.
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
    pub fn poll(&mut self, now: Now) -> Action<'_, Outstation<A, D>> {
        token::poll(self.outstation, now)
    }

    /// Manage the outstations' databases and the decode level during the session
    pub fn manage(&mut self) -> Management<'_, A, D> {
        self.outstation.manage()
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
    /// [`Session::poll`]
    ///
    /// Dropping the future before it's first polled leaves the input ready. Dropping it while it
    /// awaits a callback abandons the input and resets that outstation's protocol state at the
    /// next poll.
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
            let receiver = stack.receiver();
            if receiver.pop_message().is_some() {
                keep_alive.on_activity(now);
                return;
            }
            let Some(fragment) = receiver.pop_fragment() else {
                return;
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

#[cfg(test)]
mod test_access {
    //! What tests look at inside the channel a session runs

    use super::*;
    use crate::outstation::session::state::ConfirmWaitInfo;
    use crate::transport::writer::Transmission;

    impl<A: OutstationApplication, D: DatabaseAccess> Session<'_, A, D> {
        /// The confirm the outstation at `address` waits for, if any
        pub(in crate::outstation::session) fn confirm_wait_info(
            &self,
            address: EndpointAddress,
        ) -> Option<ConfirmWaitInfo> {
            self.outstation
                .stations
                .iter()
                .find(|x| x.address() == address)
                .and_then(|x| x.confirm_wait_info())
        }

        /// Where the staged transmission has got, if one is staged, and the transport sequence number
        /// the next frame it formats takes
        pub(crate) fn formatting(&self) -> (Option<Transmission>, u8) {
            (
                self.outstation
                    .stations
                    .iter()
                    .find_map(|x| x.transmission()),
                self.outstation.stack.next_seq(),
            )
        }
    }
}
