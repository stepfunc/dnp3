// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use alloc::vec::Vec;
use core::time::Duration;

use crate::app::Period;
use crate::app::format::write::HeaderWriter;
use crate::link::EndpointAddress;
use crate::master::association::Next;
use crate::master::error::TaskErrorDetail;
use crate::master::request::PollRequest;
use crate::util::clock::MonotonicTime;

/// The id the master gives a poll when it's added
///
/// It names one poll of that master only: another master's poll can have the same id.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PollId {
    address: EndpointAddress,
    serial: u64,
}

impl PollId {
    /// Rebuild an id from the parts [`Self::address`] and [`Self::serial`] returned
    pub const fn from_raw_parts(address: EndpointAddress, serial: u64) -> Self {
        Self { address, serial }
    }

    /// The address of the poll's association
    pub const fn address(self) -> EndpointAddress {
        self.address
    }

    /// The serial the master gave the poll
    pub const fn serial(self) -> u64 {
        self.serial
    }
}

/// A periodic poll of an association
struct Poll {
    serial: u64,
    /// Read request to perform
    request: PollRequest,
    /// Period to wait between two polls
    period: Period,
    /// Next instant to send the request: `None` past the end of time, or once disabled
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
    let elapsed = now.to_elapsed().checked_add(period.into())?;
    Some(MonotonicTime::from_elapsed(elapsed))
}

/// The polls of an association, in the order they were added, which is the order of their serials
pub(crate) struct PollMap {
    polls: Vec<Poll>,
}

impl PollMap {
    pub(crate) fn new() -> Self {
        Self { polls: Vec::new() }
    }

    /// Add a poll whose first run is one period after `now`
    pub(crate) fn add(
        &mut self,
        serial: u64,
        request: PollRequest,
        period: Period,
        now: MonotonicTime,
    ) {
        self.polls.push(Poll {
            serial,
            request,
            period,
            next: after(period, now),
            demands: 0,
            disabled: false,
        });
    }

    fn get_mut(&mut self, serial: u64) -> Option<&mut Poll> {
        self.polls.iter_mut().find(|poll| poll.serial == serial)
    }

    pub(crate) fn remove(&mut self, serial: u64) -> bool {
        let count = self.polls.len();
        self.polls.retain(|poll| poll.serial != serial);
        self.polls.len() < count
    }

    pub(crate) fn demand(&mut self, serial: u64) -> bool {
        if let Some(poll) = self.get_mut(serial) {
            poll.demand();
            true
        } else {
            false
        }
    }

    /// Schedule the poll after `run` completes: one period later, or at once if it was demanded
    /// while it ran, unless it's disabled
    pub(crate) fn complete(&mut self, run: PollRun, now: MonotonicTime) {
        if let Some(x) = self.get_mut(run.serial)
            && x.demands == run.demands
            && !x.disabled
        {
            x.next = after(x.period, now);
        }
    }

    /// Disable the poll of `run`, whose request can't be formatted: it stays until it's removed,
    /// but never runs again
    pub(crate) fn disable(&mut self, run: PollRun) {
        if let Some(x) = self.get_mut(run.serial) {
            x.disable();
        }
    }

    /// The poll due at `now`, sharing its request, or when the next one is
    pub(crate) fn next(&self, now: MonotonicTime) -> Next<ActivePoll> {
        let mut earliest: Option<MonotonicTime> = None;

        for poll in &self.polls {
            if poll.is_ready(now) {
                return Next::Now(ActivePoll {
                    run: PollRun {
                        serial: poll.serial,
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
    /// Make the poll due at any time: the next poll finds it ready, whatever its time
    fn demand(&mut self) {
        if self.disabled {
            return;
        }
        self.next = Some(MonotonicTime::from_elapsed(Duration::ZERO));
        self.demands = self.demands.wrapping_add(1);
    }

    fn disable(&mut self) {
        self.disabled = true;
        self.next = None;
    }

    fn is_ready(&self, now: MonotonicTime) -> bool {
        if let Some(next) = self.next {
            return next <= now;
        }
        false
    }
}
