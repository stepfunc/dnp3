// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::collections::BTreeMap;

use crate::app::format::write::HeaderWriter;
use crate::app::{Period, Shutdown};
use crate::link::EndpointAddress;
use crate::master::association::Next;
use crate::master::error::{PollError, TaskErrorDetail};
use crate::master::handler::Channel;
use crate::master::promise::Promise;
use crate::master::request::{PollRequest, ReadRequest};
use crate::master::MasterApplication;
use crate::util::clock::MonotonicTime;

/// The id of a poll: its association, and the serial the master gives the poll when it's added
///
/// Serials come from one sequence for the whole master, so an id doesn't name a poll of another
/// association, or a poll added after its association was removed and added again. The sequence
/// wraps after 2^64 polls.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct PollId {
    address: EndpointAddress,
    serial: u64,
}

impl PollId {
    /// The id of the poll of the association with `address` whose serial is `serial`. The master
    /// checks that it names a poll when it's used.
    pub(crate) const fn from_raw_parts(address: EndpointAddress, serial: u64) -> Self {
        Self { address, serial }
    }

    /// The address of the poll's association
    pub(crate) const fn address(self) -> EndpointAddress {
        self.address
    }

    /// The serial the master gave the poll
    pub(crate) const fn serial(self) -> u64 {
        self.serial
    }
}

/// A periodic poll of an association
struct Poll {
    /// Read request to perform
    request: PollRequest,
    /// Period to wait between two polls
    period: Period,
    /// Next instant to send the request: `None` until the master starts, past the end of time, or
    /// once disabled
    next: Option<MonotonicTime>,
    /// How many times the poll was demanded, so a run can tell if it was demanded meanwhile
    demands: u64,
    /// Its request can't be formatted, so it never runs again, even on demand
    disabled: bool,
}

/// A run of a poll: which poll, and how many times it was demanded when the run started
#[derive(Copy, Clone)]
pub(crate) struct PollRun {
    pub(crate) serial: u64,
    demands: u64,
}

/// A poll that's due: its run, and the request the run sends
pub(crate) struct ActivePoll {
    run: PollRun,
    request: PollRequest,
}

impl ActivePoll {
    /// This run of the poll
    pub(crate) fn run(&self) -> PollRun {
        self.run
    }

    pub(crate) fn format(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorDetail> {
        self.request.format(writer)
    }
}

/// The time one period after `now`, or `None` past the end of time
fn after(period: Period, now: MonotonicTime) -> Option<MonotonicTime> {
    now.checked_add(period.into())
}

/// Map of all the polls of an association, by serial
pub(crate) struct PollMap {
    polls: BTreeMap<u64, Poll>,
}

impl PollMap {
    pub(crate) fn new() -> Self {
        Self {
            polls: BTreeMap::new(),
        }
    }

    /// Add a poll whose first run is one period after `now`, or, if the master hasn't started, one
    /// period after it does
    pub(crate) fn add(
        &mut self,
        serial: u64,
        request: PollRequest,
        period: Period,
        now: Option<MonotonicTime>,
    ) {
        let poll = Poll {
            request,
            period,
            next: now.and_then(|now| after(period, now)),
            demands: 0,
            disabled: false,
        };
        self.polls.insert(serial, poll);
    }

    /// Start the timers of the polls added before the master started at `now`. A poll demanded
    /// meanwhile stays due.
    pub(crate) fn start(&mut self, now: MonotonicTime) {
        for poll in self.polls.values_mut() {
            if poll.next.is_none() && !poll.disabled {
                poll.next = after(poll.period, now);
            }
        }
    }

    pub(crate) fn remove(&mut self, serial: u64) -> bool {
        self.polls.remove(&serial).is_some()
    }

    pub(crate) fn demand(&mut self, serial: u64, now: MonotonicTime) -> bool {
        if let Some(poll) = self.polls.get_mut(&serial) {
            poll.demand(now);
            true
        } else {
            false
        }
    }

    /// Schedule the poll after `run` completes: one period later, or at once if it was demanded
    /// while it ran
    pub(crate) fn complete(&mut self, run: PollRun, now: MonotonicTime) {
        if let Some(x) = self.polls.get_mut(&run.serial) {
            if x.demands == run.demands {
                x.reset_next(now)
            }
        }
    }

    /// Disable the poll of `run`, whose request can't be formatted: it stays until it's removed,
    /// but never runs again
    pub(crate) fn disable(&mut self, run: PollRun) {
        if let Some(x) = self.polls.get_mut(&run.serial) {
            x.disable();
        }
    }

    /// The poll due at `now`, sharing its request, or when the next one is
    pub(crate) fn next(&self, now: MonotonicTime) -> Next<ActivePoll> {
        let mut earliest: Option<MonotonicTime> = None;

        for (serial, poll) in &self.polls {
            if poll.is_ready(now) {
                return Next::Now(ActivePoll {
                    run: PollRun {
                        serial: *serial,
                        demands: poll.demands,
                    },
                    request: poll.request.clone(),
                });
            }

            if let Some(x) = poll.next {
                earliest = Some(earliest.map_or(x, |e| e.min(x)));
            }
        }

        match earliest {
            Some(x) => Next::NotBefore(x),
            None => Next::None,
        }
    }
}

impl Poll {
    fn demand(&mut self, now: MonotonicTime) {
        if self.disabled {
            return;
        }
        self.next = Some(now);
        self.demands = self.demands.wrapping_add(1);
    }

    fn disable(&mut self) {
        self.disabled = true;
        self.next = None;
    }

    fn reset_next(&mut self, now: MonotonicTime) {
        self.next = after(self.period, now)
    }

    fn is_ready(&self, now: MonotonicTime) -> bool {
        if let Some(next) = self.next {
            return next <= now;
        }
        false
    }
}

pub(crate) enum PollMsg {
    /// replies with the id of the new poll
    Add(
        EndpointAddress,
        ReadRequest,
        Period,
        Promise<Result<PollId, PollError>>,
    ),
    Remove(PollId),
    Demand(PollId),
}

/// Handle to a poll bound to a master association
///
/// Dropping it leaves the poll running. Like every handle made from the master's channel, it
/// keeps the master running while it exists.
#[must_use = "dropping the handle leaves the poll running, but the master shuts down once its channel and every handle to it are dropped"]
pub struct PollHandle<A: MasterApplication> {
    channel: Channel<A>,
    pub(crate) id: PollId,
}

// written out, since a derive would require `A: Clone`
impl<A: MasterApplication> Clone for PollHandle<A> {
    fn clone(&self) -> Self {
        Self {
            channel: self.channel.clone(),
            id: self.id,
        }
    }
}

impl<A: MasterApplication> std::fmt::Debug for PollHandle<A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PollHandle")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl<A: MasterApplication> PollHandle<A> {
    pub(crate) fn new(channel: Channel<A>, id: PollId) -> Self {
        Self { channel, id }
    }

    /// Flag the poll for immediate execution prior to its period elapsing
    ///
    /// If the poll is running, it runs again as soon as that run completes.
    pub async fn demand(&self) -> Result<(), Shutdown> {
        self.channel
            .send_poll_message(PollMsg::Demand(self.id))
            .await
    }

    /// Remove the poll from the association
    pub async fn remove(self) -> Result<(), Shutdown> {
        self.channel
            .send_poll_message(PollMsg::Remove(self.id))
            .await
    }
}
