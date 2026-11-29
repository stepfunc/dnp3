// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::collections::BTreeMap;
use std::time::Duration;

use crate::app::format::write::HeaderWriter;
use crate::app::Shutdown;
use crate::master::association::Next;
use crate::master::error::{PollError, PollErrorKind, TaskErrorKind};
use crate::master::handler::AssociationHandle;
use crate::master::request::ReadRequest;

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
    period: PollPeriod,
    /// Next instant to send the request (`None` if it was just created)
    next: Option<MonotonicTime>,
    /// How many times the poll was demanded, so a run can tell if it was demanded meanwhile
    demands: u64,
}

/// How long a poll waits between runs: at least [`PollPeriod::MIN`], with no maximum. A run that
/// fails before anything is written (a request too large for the transmit buffer) is due again one
/// period later. With a zero period it was due at once, and the master ran it again and again
/// without reading its handles' messages
#[derive(Copy, Clone)]
pub(crate) struct PollPeriod(Duration);

impl PollPeriod {
    /// The shortest period, which shorter ones are raised to
    pub(crate) const MIN: Duration = Duration::from_millis(1);

    fn saturating(period: Duration) -> Self {
        Self(period.max(Self::MIN))
    }

    fn after(self, now: MonotonicTime) -> Option<MonotonicTime> {
        now.checked_add(self.0)
    }
}

/// Map of all the polls of an association
pub(crate) struct PollMap {
    #[cfg(feature = "unstable")]
    timer_state: TimerState,
    id: u64,
    polls: BTreeMap<u64, Poll>,
}

#[cfg(feature = "unstable")]
#[derive(Copy, Clone, PartialEq)]
enum TimerState {
    Deferred,
    Running,
}

impl PollMap {
    pub(crate) fn new() -> Self {
        Self {
            #[cfg(feature = "unstable")]
            timer_state: TimerState::Running,
            id: 0,
            polls: BTreeMap::new(),
        }
    }

    #[cfg(feature = "unstable")]
    pub(crate) fn new_deferred() -> Self {
        Self {
            timer_state: TimerState::Deferred,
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
        #[cfg(feature = "unstable")]
        let poll = match self.timer_state {
            TimerState::Deferred => Poll::new_deferred(id, request, period),
            TimerState::Running => Poll::new(id, request, period, now),
        };
        #[cfg(not(feature = "unstable"))]
        let poll = Poll::new(id, request, period, now);
        self.polls.insert(id, poll);
        id
    }

    /// Start all timers that were deferred during configuration.
    ///
    /// Returns `true` only when this call transitions the map to running.
    #[cfg(feature = "unstable")]
    pub(crate) fn start(&mut self, now: MonotonicTime) -> bool {
        if self.timer_state == TimerState::Running {
            return false;
        }

        self.timer_state = TimerState::Running;
        for poll in self.polls.values_mut() {
            poll.start(now);
        }
        true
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
    pub(crate) fn complete(&mut self, run: &Poll, now: MonotonicTime) {
        if let Some(x) = self.polls.get_mut(&run.id) {
            if x.demands == run.demands {
                x.reset_next(now)
            }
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
        let period = PollPeriod::saturating(period);
        Self {
            id,
            request,
            period,
            next: period.after(now),
            demands: 0,
        }
    }

    #[cfg(feature = "unstable")]
    fn new_deferred(id: u64, request: ReadRequest, period: Duration) -> Self {
        Self {
            id,
            request,
            period: PollPeriod::saturating(period),
            next: None,
            demands: 0,
        }
    }

    #[cfg(feature = "unstable")]
    fn start(&mut self, now: MonotonicTime) {
        self.next = self.period.after(now);
    }

    pub(crate) fn format(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorKind> {
        self.request.format(writer)
    }

    pub(crate) fn demand(&mut self, now: MonotonicTime) {
        self.next = Some(now);
        self.demands = self.demands.wrapping_add(1);
    }

    pub(crate) fn reset_next(&mut self, now: MonotonicTime) {
        self.next = self.period.after(now)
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
    AddPoll(
        AssociationHandle,
        ReadRequest,
        Duration,
        Promise<Result<PollHandle, PollError>>,
    ),
    RemovePoll(u64),
    Demand(u64),
}

impl PollMsg {
    pub(crate) fn on_error(self, err: PollErrorKind) {
        match self {
            PollMsg::AddPoll(_, _, _, callback) => callback.complete(Err(err.into())),
            PollMsg::RemovePoll(_) => {}
            PollMsg::Demand(_) => {}
        }
    }
}

/// Handle to a poll bound to a master association
#[derive(Clone)]
pub struct PollHandle {
    association: AssociationHandle,
    id: u64,
}

impl std::fmt::Debug for PollHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PollHandle")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl PollHandle {
    /// FFI only
    #[doc(hidden)]
    #[cfg(feature = "ffi")]
    pub fn get_id(&self) -> u64 {
        self.id
    }

    /// FFI only
    #[doc(hidden)]
    #[cfg(feature = "ffi")]
    pub fn create(association: AssociationHandle, id: u64) -> Self {
        Self::new(association, id)
    }

    pub(crate) fn new(association: AssociationHandle, id: u64) -> Self {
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

#[cfg(test)]
#[cfg(feature = "unstable")]
mod tests {
    use super::*;
    use crate::master::Classes;

    fn request() -> ReadRequest {
        ReadRequest::new().add_classes(Classes::all())
    }

    #[test]
    fn deferred_polls_are_scheduled_from_start_time() {
        let period = Duration::from_secs(5);
        let start = MonotonicTime::from_elapsed(Duration::from_secs(100));
        let mut polls = PollMap::new_deferred();
        polls.add(request(), period, start);

        assert!(matches!(polls.next(start), Next::None));
        assert!(polls.start(start));

        match polls.next(start) {
            Next::NotBefore(deadline) => assert_eq!(deadline, start.saturating_add(period)),
            _ => panic!("expected a scheduled poll"),
        }
    }

    #[test]
    fn starting_twice_does_not_reset_poll_deadlines() {
        let period = Duration::from_secs(5);
        let start = MonotonicTime::from_elapsed(Duration::from_secs(100));
        let mut polls = PollMap::new_deferred();
        polls.add(request(), period, start);

        assert!(polls.start(start));
        assert!(!polls.start(start.saturating_add(Duration::from_secs(1))));

        match polls.next(start) {
            Next::NotBefore(deadline) => assert_eq!(deadline, start.saturating_add(period)),
            _ => panic!("expected a scheduled poll"),
        }
    }
}
