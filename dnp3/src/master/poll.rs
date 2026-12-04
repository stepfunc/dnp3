// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::collections::BTreeMap;
use std::time::Duration;

use crate::app::format::write::HeaderWriter;
use crate::app::{Period, Shutdown};
use crate::master::association::Next;
use crate::master::error::{PollError, PollErrorKind, TaskErrorKind};
use crate::master::handler::AssociationHandle;
use crate::master::request::ReadRequest;
use crate::master::MasterApplication;

use crate::master::completion::Complete;
use crate::master::promise::Promise;
use crate::util::clock::MonotonicTime;

/// Periodic poll representation
#[derive(Clone)]
pub(crate) struct Poll {
    /// Unique ID of the poll
    pub(crate) id: u64,
    /// Read request to perform
    request: ReadRequest,
    /// Period to wait between two polls
    period: Period,
    /// Next instant to send the request, `None` past the end of time or once disabled
    next: Option<MonotonicTime>,
    /// How many times the poll was demanded, so a run can tell if it was demanded meanwhile
    demands: u64,
    /// Its request can't be formatted, so it never runs again, even on demand
    disabled: bool,
}

/// A run of a poll: which poll, and how many times it was demanded when the run started
#[derive(Copy, Clone)]
pub(crate) struct PollRun {
    pub(crate) id: u64,
    demands: u64,
}

/// The time one period after `now`, or `None` past the end of time
fn after(period: Period, now: MonotonicTime) -> Option<MonotonicTime> {
    now.checked_add(period.into())
}

/// Map of all the polls of an association
pub(crate) struct PollMap {
    id: u64,
    polls: BTreeMap<u64, Poll>,
}

impl PollMap {
    pub(crate) fn new() -> Self {
        Self {
            id: 0,
            polls: BTreeMap::new(),
        }
    }

    pub(crate) fn add(
        &mut self,
        request: ReadRequest,
        period: Duration,
        now: MonotonicTime,
    ) -> u64 {
        let id = self.id;
        self.id = self.id.wrapping_add(1);
        self.polls.insert(id, Poll::new(id, request, period, now));
        id
    }

    pub(crate) fn remove(&mut self, id: u64) -> bool {
        self.polls.remove(&id).is_some()
    }

    pub(crate) fn demand(&mut self, id: u64, now: MonotonicTime) -> bool {
        if let Some(poll) = self.polls.get_mut(&id) {
            poll.demand(now);
            true
        } else {
            false
        }
    }

    /// Schedule the poll after `run` completes: one period later, or at once if it was demanded
    /// while it ran
    pub(crate) fn complete(&mut self, run: PollRun, now: MonotonicTime) {
        if let Some(x) = self.polls.get_mut(&run.id) {
            if x.demands == run.demands {
                x.reset_next(now)
            }
        }
    }

    /// Disable the poll of `run`, whose request can't be formatted: it stays until it's removed,
    /// but never runs again
    pub(crate) fn disable(&mut self, run: PollRun) {
        if let Some(x) = self.polls.get_mut(&run.id) {
            x.disable();
        }
    }

    pub(crate) fn next(&self, now: MonotonicTime) -> Next<Poll> {
        let mut earliest: Option<MonotonicTime> = None;

        for poll in self.polls.values() {
            if poll.is_ready(now) {
                return Next::Now(poll.clone());
            }

            if let Some(x) = poll.next() {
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
    pub(crate) fn new(id: u64, request: ReadRequest, period: Duration, now: MonotonicTime) -> Self {
        let period = Period::saturating(period);
        Self {
            id,
            request,
            period,
            next: after(period, now),
            demands: 0,
            disabled: false,
        }
    }

    /// This run of the poll
    pub(crate) fn run(&self) -> PollRun {
        PollRun {
            id: self.id,
            demands: self.demands,
        }
    }

    pub(crate) fn format(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorKind> {
        self.request.format(writer)
    }

    pub(crate) fn demand(&mut self, now: MonotonicTime) {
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

    pub(crate) fn reset_next(&mut self, now: MonotonicTime) {
        self.next = after(self.period, now)
    }

    pub(crate) fn is_ready(&self, now: MonotonicTime) -> bool {
        if let Some(next) = self.next {
            return next <= now;
        }
        false
    }

    pub(crate) fn next(&self) -> Option<MonotonicTime> {
        self.next
    }
}

pub(crate) enum PollMsg {
    /// replies with the id of the new poll
    AddPoll(ReadRequest, Duration, Promise<Result<u64, PollError>>),
    RemovePoll(u64),
    Demand(u64),
}

impl PollMsg {
    pub(crate) fn on_error(self, err: PollErrorKind) {
        match self {
            PollMsg::AddPoll(_, _, callback) => callback.complete(Err(err.into())),
            PollMsg::RemovePoll(_) => {}
            PollMsg::Demand(_) => {}
        }
    }
}

/// Handle to a poll bound to a master association
///
/// Dropping it leaves the poll running. Like every handle made from the master's channel, it
/// keeps the master running while it exists.
#[must_use = "dropping the handle leaves the poll running, but the master shuts down once its channel and every handle to it are dropped"]
pub struct PollHandle<A: MasterApplication> {
    association: AssociationHandle<A>,
    pub(crate) id: u64,
}

// written out, since a derive would require `A: Clone`
impl<A: MasterApplication> Clone for PollHandle<A> {
    fn clone(&self) -> Self {
        Self {
            association: self.association.clone(),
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
    pub(crate) fn new(association: AssociationHandle<A>, id: u64) -> Self {
        Self { association, id }
    }

    /// Flag the poll for immediate execution prior to its period elapsing
    ///
    /// If the poll is running, it runs again as soon as that run completes.
    pub async fn demand(&self) -> Result<(), Shutdown> {
        self.association
            .send_poll_message(PollMsg::Demand(self.id))
            .await
    }

    /// Remove the poll from the association
    pub async fn remove(self) -> Result<(), Shutdown> {
        self.association
            .send_poll_message(PollMsg::RemovePoll(self.id))
            .await
    }
}
