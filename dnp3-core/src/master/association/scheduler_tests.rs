// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Property test of how a master channel picks its next task (`AssociationMap::next_task`),
//! against a model of the scheduling rules listed below. The guide's scheduling page
//! (`guide/docs/api/master/scheduling.mdx`) gives users an overview of the same rules.
//!
//! The associations run without I/O on a test clock. Each step asks the scheduler for the next
//! task and compares it with the model's prediction. The task is then answered, or times out,
//! through the calls the session makes, while generated events (unsolicited IIN bits, requests,
//! poll changes and time) arrive, and the model sees the same events.
//!
//! The model's rules:
//! - user requests of every association go before anything else, oldest first per association;
//! - associations take turns in the order added, and the one that starts a task goes to the back,
//!   as does one whose time sync fails to start, after which the scan starts over;
//! - within an association: clear restart, disable unsolicited, time sync, integrity scan, enable
//!   unsolicited, event scan, then the first due poll in the order added, then the keep-alive;
//! - a failed automatic task retries after a delay that starts at the minimum and doubles with
//!   each consecutive failure up to the maximum, and blocks everything after it until then;
//! - a failed time sync blocks nothing and retries after the integrity scan, so a failed task
//!   ahead of it holds up its retry;
//! - a poll runs one period after it's added or after its last run ends, at once when demanded,
//!   and again as soon as a run ends if it was demanded during the run; a period shorter than
//!   1 ms counts as 1 ms;
//! - when nothing is ready, the channel sleeps until the earliest time something becomes ready.
//!
//! A fairness bound is checked as well: an association with ready work waits at most one pick per
//! association ahead of it in line with ready work of the same kind (user or automatic). A time
//! sync that fails to start takes its association's turn.
//!
//! The model is written from these rules, not from `associations.rs`, and shares no code with the
//! scheduler; examples at the end of this file check the model's own rules. The harness completes
//! each task as the session does, through the tasks' own completion calls, so that plumbing is
//! part of what is tested rather than of the oracle.
//!
//! The generator starts 1 to 3 associations (up to 6 as more are added) and runs up to 40
//! operations: steps with an answer or a timeout, events between and during tasks, sleeping to
//! the deadline the scheduler asked for, reconnecting, and adding and removing associations. The
//! configurations cover every automatic task, with and without a local clock, keep-alives off, at
//! 1 ms or at a few seconds, and short and long retry bounds; each IIN bit is set now and then.
//! User requests are class scan reads and time syncs, which fail to start without a local
//! clock. Not generated: other user tasks, time synchronization procedures that take more than
//! one request, a full user request queue, and associations started after they are added. A
//! failed task ahead of a failed time sync whose retry is earlier comes up in only some runs, so
//! `sleeps_past_a_failed_time_sync_held_up_by_a_failed_integrity_scan` pins it.

#![expect(
    clippy::arithmetic_side_effects,
    reason = "the model adds delays to instants and counts failures"
)]

use alloc::collections::VecDeque;

use proptest::prelude::*;

use super::associations::*;

use super::AssociationConfig;
use crate::app::EventClasses;
use crate::app::Iin;
use crate::app::ResponseHeader;
use crate::app::RetryStrategy;
use crate::app::Sequence;
use crate::app::Timestamp;
use crate::app::parse::options::ParseOptions;
use crate::app::parse::parser::ParsedFragment;
use crate::app::parse::parser::Response;
use crate::app::{Iin1, Iin2, Period};
use crate::driver::PhysAddr;
use crate::link::EndpointAddress;
use crate::master::MasterApplication;
use crate::master::completion::Complete;
use crate::master::error::PollErrorDetail;
use crate::master::error::{TaskError, TaskErrorDetail, TimeSyncError};
use crate::master::extract::Delivered;
use crate::master::poll::PollId;
use crate::master::request::ReadRequest;
use crate::master::request::{Classes, TimeSyncProcedure};
use crate::master::session::read::ReadOutcome;
use crate::master::tasks::auto::AutoTask;
use crate::master::tasks::read::SingleReadTask;
use crate::master::tasks::time::PendingTimeSync;
use crate::master::tasks::{AssociationTask, ReadTask, Task};
use crate::master::tasks::{NonReadTask, SolicitedTask};
use crate::master::test_fixtures::{Slot, TestCompletions, TestSink};
use crate::master::{NoReader, ReadAction, ReadHandler};
use crate::util::clock::{MonotonicTime, Now};
use crate::util::test_support::WallClockBound;
use core::num::NonZeroU16;
use core::time::Duration;

/// What the channel starts, as the model names it
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Work {
    User,
    ClearRestart,
    DisableUnsolicited,
    TimeSync,
    Integrity,
    EnableUnsolicited,
    EventScan(EventClasses),
    /// a poll, by the order it was added to its association
    Poll(usize),
    KeepAlive,
    /// a task the model never schedules
    Unexpected,
}

/// A user request, as the model names it
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum UserTask {
    /// a class scan read
    Read,
    /// a time sync with a procedure of one request
    TimeSync,
}

/// A time sync that failed to start for lack of a clock, taking its association's turn
#[derive(Copy, Clone, Debug)]
struct FailedStart {
    assoc: usize,
    /// the id of the request, if a user made it
    user: Option<u32>,
}

/// What `next_task` returned, with associations named by the order they were added
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Observed {
    Run { assoc: usize, work: Work },
    NotBefore(MonotonicTime),
    Nothing,
}

/// What the model expects `next_task` to return
#[derive(Clone, Debug, PartialEq)]
enum Prediction {
    Run {
        assoc: usize,
        work: Work,
        /// the id of the user request
        user: Option<u32>,
    },
    /// Sleep until the earliest time some work becomes ready
    Sleep(MonotonicTime),
    Nothing,
}

impl Prediction {
    fn accepts(&self, now: MonotonicTime, observed: Observed) -> bool {
        match (self, observed) {
            (Self::Run { assoc, work, .. }, Observed::Run { assoc: a, work: w }) => {
                *assoc == a && *work == w
            }
            (Self::Sleep(wake), Observed::NotBefore(at)) => at > now && at == *wake,
            (Self::Nothing, Observed::Nothing) => true,
            _ => false,
        }
    }
}

#[derive(Copy, Clone, Debug)]
struct Config {
    disable_unsolicited: bool,
    enable_unsolicited: bool,
    integrity: bool,
    time_sync: bool,
    /// whether the application can provide the time for a time sync
    has_clock: bool,
    integrity_on_overflow: bool,
    event_scan: EventClasses,
    keep_alive: Option<Duration>,
    retry_min: Duration,
    retry_max: Duration,
}

impl Config {
    /// The delay before the retry that follows `failures` consecutive failures
    fn retry_delay(&self, failures: u32) -> Duration {
        let factor = 1u32.checked_shl(failures - 1).unwrap_or(u32::MAX);
        self.retry_min
            .checked_mul(factor)
            .map_or(self.retry_max, |delay| delay.min(self.retry_max))
    }

    fn association_config(&self) -> AssociationConfig {
        fn classes(enabled: bool) -> EventClasses {
            if enabled {
                EventClasses::all()
            } else {
                EventClasses::none()
            }
        }

        AssociationConfig {
            response_timeout: Period::from_secs(5),
            disable_unsol_classes: classes(self.disable_unsolicited),
            enable_unsol_classes: classes(self.enable_unsolicited),
            startup_integrity_classes: if self.integrity {
                Classes::all()
            } else {
                Classes::none()
            },
            auto_time_sync: self
                .time_sync
                .then_some(TimeSyncProcedure::DirectWriteAbsTime),
            auto_tasks_retry_strategy: RetryStrategy::new(
                Period::saturating(self.retry_min),
                Period::saturating(self.retry_max),
            ),
            keep_alive: self.keep_alive.map(Period::saturating),
            auto_integrity_scan_on_buffer_overflow: self.integrity_on_overflow,
            event_scan_on_events_available: self.event_scan,
            max_queued_user_requests: NonZeroU16::new(1000).unwrap(),
        }
    }
}

/// The IIN bits a response carries
#[derive(Copy, Clone, Debug, Default)]
struct IinBits {
    restart: bool,
    need_time: bool,
    class1: bool,
    class2: bool,
    class3: bool,
    overflow: bool,
    /// one of the IIN2 request errors, by bit (0 to 2)
    reject: Option<u8>,
    config_corrupt: bool,
}

impl IinBits {
    fn iin(&self) -> Iin {
        fn bit(set: bool, position: u8) -> u8 {
            u8::from(set) << position
        }

        // IIN1: class 1 to 3 events are bits 1 to 3, NEED_TIME is bit 4, DEVICE_RESTART is bit 7.
        // IIN2: the request errors are bits 0 to 2, EVENT_BUFFER_OVERFLOW is bit 3,
        // CONFIG_CORRUPT is bit 5
        let iin1 = bit(self.class1, 1)
            | bit(self.class2, 2)
            | bit(self.class3, 3)
            | bit(self.need_time, 4)
            | bit(self.restart, 7);
        let iin2 = self.reject.map_or(0, |position| bit(true, position))
            | bit(self.overflow, 3)
            | bit(self.config_corrupt, 5);
        Iin::new(Iin1::new(iin1), Iin2::new(iin2))
    }

    fn events(&self) -> EventClasses {
        EventClasses::new(self.class1, self.class2, self.class3)
    }
}

#[derive(Copy, Clone, Debug)]
struct Answer {
    iin: IinBits,
    /// whether a read's response carried events
    events: bool,
}

#[derive(Copy, Clone, Debug)]
enum Outcome {
    Timeout,
    Answer(Answer),
}

/// The state of an automatic task
#[derive(Copy, Clone, Debug, PartialEq)]
enum Auto {
    Idle,
    Pending,
    /// failed `failures` times in a row, and retries at `at`
    Retry {
        failures: u32,
        at: MonotonicTime,
    },
}

impl Auto {
    fn demand(&mut self) {
        if *self == Self::Idle {
            *self = Self::Pending;
        }
    }

    fn fail(&mut self, now: MonotonicTime, config: &Config) {
        let failures = match *self {
            Self::Retry { failures, .. } => failures + 1,
            Self::Idle | Self::Pending => 1,
        };
        *self = Self::Retry {
            failures,
            at: now.saturating_add(config.retry_delay(failures)),
        };
    }
}

#[derive(Copy, Clone, Debug)]
struct ModelPoll {
    period: Duration,
    next: MonotonicTime,
}

/// What an association does next
#[derive(Clone, Debug, PartialEq)]
enum AssocNext {
    Run(Work),
    /// nothing is ready until this time, if anything is waiting
    Sleep(Option<MonotonicTime>),
}

fn earliest(lhs: Option<MonotonicTime>, rhs: Option<MonotonicTime>) -> Option<MonotonicTime> {
    match (lhs, rhs) {
        (Some(lhs), Some(rhs)) => Some(lhs.min(rhs)),
        (lhs, None) => lhs,
        (None, rhs) => rhs,
    }
}

#[derive(Clone, Debug)]
struct ModelAssociation {
    config: Config,
    clear_restart: Auto,
    disable_unsolicited: Auto,
    time_sync: Auto,
    integrity: Auto,
    enable_unsolicited: Auto,
    event_scan: Auto,
    /// the event classes the last response reported
    events: EventClasses,
    /// the polls in the order added, `None` once removed
    polls: Vec<Option<ModelPoll>>,
    keep_alive_at: Option<MonotonicTime>,
    /// the queued user requests, oldest first
    requests: VecDeque<(u32, UserTask)>,
}

impl ModelAssociation {
    fn new(config: Config, now: MonotonicTime) -> Self {
        let mut association = Self {
            config,
            clear_restart: Auto::Idle,
            disable_unsolicited: Auto::Idle,
            time_sync: Auto::Idle,
            integrity: Auto::Idle,
            enable_unsolicited: Auto::Idle,
            event_scan: Auto::Idle,
            events: EventClasses::none(),
            polls: Vec::new(),
            keep_alive_at: config.keep_alive.map(|timeout| now.saturating_add(timeout)),
            requests: VecDeque::new(),
        };
        association.start_communicating();
        association
    }

    /// The association (re)starts communicating: the startup sequence runs from the beginning
    fn start_communicating(&mut self) {
        self.clear_restart = Auto::Idle;
        self.disable_unsolicited = Auto::Pending;
        self.time_sync = Auto::Idle;
        self.integrity = Auto::Pending;
        self.enable_unsolicited = Auto::Pending;
        self.event_scan = Auto::Idle;
        self.requests.clear();
    }

    fn events_to_scan(&self) -> EventClasses {
        self.events & self.config.event_scan
    }

    /// Something was received from the outstation
    fn received(&mut self, now: MonotonicTime) {
        self.keep_alive_at = self
            .config
            .keep_alive
            .map(|timeout| now.saturating_add(timeout));
    }

    fn observe_iin(&mut self, iin: IinBits) {
        if iin.restart {
            self.clear_restart.demand();
            self.integrity.demand();
            self.enable_unsolicited.demand();
        }
        if iin.need_time {
            self.time_sync.demand();
        }
        if iin.overflow && self.config.integrity_on_overflow {
            self.integrity.demand();
        }
        self.events = iin.events();
        if self.events_to_scan().any() {
            self.event_scan.demand();
        }
    }

    /// The next work, after failing any time sync that can't start for lack of a clock
    fn next(&mut self, now: MonotonicTime) -> AssocNext {
        loop {
            match self.select(now) {
                AssocNext::Run(Work::TimeSync) if !self.config.has_clock => {
                    let config = self.config;
                    self.time_sync.fail(now, &config);
                }
                next => return next,
            }
        }
    }

    fn select(&self, now: MonotonicTime) -> AssocNext {
        let config = &self.config;
        let time_sync_failed = matches!(self.time_sync, Auto::Retry { .. });
        let to_scan = self.events_to_scan();

        // (work, state, whether it applies)
        let order = [
            (Work::ClearRestart, self.clear_restart, true),
            (
                Work::DisableUnsolicited,
                self.disable_unsolicited,
                config.disable_unsolicited,
            ),
            (
                Work::TimeSync,
                self.time_sync,
                config.time_sync && !time_sync_failed,
            ),
            (Work::Integrity, self.integrity, config.integrity),
            (
                Work::TimeSync,
                self.time_sync,
                config.time_sync && time_sync_failed,
            ),
            (
                Work::EnableUnsolicited,
                self.enable_unsolicited,
                config.enable_unsolicited,
            ),
            (Work::EventScan(to_scan), self.event_scan, to_scan.any()),
        ];

        // a failed time sync that isn't due blocks nothing, but once nothing ahead of it holds it
        // up, the channel must wake for its retry
        let mut time_sync_retry = None;
        for (work, state, applies) in order {
            if !applies {
                continue;
            }
            match state {
                Auto::Idle => {}
                Auto::Pending => return AssocNext::Run(work),
                Auto::Retry { at, .. } if at <= now => return AssocNext::Run(work),
                Auto::Retry { at, .. } if work == Work::TimeSync => time_sync_retry = Some(at),
                // it holds up everything after it
                Auto::Retry { at, .. } => {
                    return AssocNext::Sleep(earliest(Some(at), time_sync_retry));
                }
            }
        }

        for (index, poll) in self.polls.iter().enumerate() {
            if let Some(poll) = poll {
                if poll.next <= now {
                    return AssocNext::Run(Work::Poll(index));
                }
            }
        }

        if let Some(at) = self.keep_alive_at {
            if at <= now {
                return AssocNext::Run(Work::KeepAlive);
            }
        }

        let mut wake = earliest(time_sync_retry, self.keep_alive_at);
        for poll in self.polls.iter().flatten() {
            wake = earliest(wake, Some(poll.next));
        }
        AssocNext::Sleep(wake)
    }

    /// The task `run` completed at `now` with this outcome
    fn complete(&mut self, run: &Running, outcome: &Outcome, now: MonotonicTime) {
        let config = self.config;
        let answer = match outcome {
            Outcome::Timeout => {
                self.failed(run, now);
                return;
            }
            Outcome::Answer(answer) => answer,
        };

        self.received(now);
        if run.work != Work::KeepAlive {
            self.observe_iin(answer.iin);
        }

        let rejected = answer.iin.reject.is_some();
        // an outstation restart during the integrity scan or ENABLE_UNSOLICITED voids the run
        let restarted = run.restart_seen || answer.iin.restart;
        match run.work {
            Work::User | Work::KeepAlive | Work::Unexpected => {}
            Work::Poll(index) => self.poll_ran(index, run.poll_demanded, now),
            Work::ClearRestart => {
                if answer.iin.restart {
                    self.clear_restart.fail(now, &config);
                } else {
                    self.clear_restart = Auto::Idle;
                }
            }
            Work::DisableUnsolicited => self.disable_unsolicited = Auto::Idle,
            Work::TimeSync => {
                if answer.iin.need_time || rejected {
                    self.time_sync.fail(now, &config);
                } else {
                    self.time_sync = Auto::Idle;
                }
            }
            Work::Integrity => self.integrity = if restarted { Auto::Pending } else { Auto::Idle },
            Work::EnableUnsolicited => {
                self.enable_unsolicited = if restarted { Auto::Pending } else { Auto::Idle }
            }
            Work::EventScan(_) => {
                // scan again at once only if this scan returned events, wasn't rejected, and its
                // response still reports events to scan
                self.event_scan = if answer.events && !rejected && self.events_to_scan().any() {
                    Auto::Pending
                } else {
                    Auto::Idle
                }
            }
        }
    }

    fn failed(&mut self, run: &Running, now: MonotonicTime) {
        let config = self.config;
        match run.work {
            Work::User | Work::KeepAlive | Work::Unexpected => {}
            Work::Poll(index) => self.poll_ran(index, run.poll_demanded, now),
            Work::ClearRestart => self.clear_restart.fail(now, &config),
            Work::DisableUnsolicited => self.disable_unsolicited.fail(now, &config),
            Work::TimeSync => self.time_sync.fail(now, &config),
            Work::Integrity => self.integrity.fail(now, &config),
            Work::EnableUnsolicited => self.enable_unsolicited.fail(now, &config),
            Work::EventScan(_) => self.event_scan.fail(now, &config),
        }
    }

    fn poll_ran(&mut self, index: usize, demanded: bool, now: MonotonicTime) {
        if let Some(Some(poll)) = self.polls.get_mut(index) {
            // a poll demanded while it ran stays due from the demand
            if !demanded {
                poll.next = now.saturating_add(poll.period);
            }
        }
    }
}

/// The task the channel is running
#[derive(Copy, Clone, Debug)]
struct Running {
    assoc: usize,
    work: Work,
    user: Option<u32>,
    poll_demanded: bool,
    /// whether the outstation reported a restart while the task ran
    restart_seen: bool,
}

/// Which associations had work ready before a pick, in line order
#[derive(Copy, Clone, Debug)]
struct Ready {
    assoc: usize,
    user: bool,
    auto: bool,
}

#[derive(Default)]
struct Model {
    /// associations by the order added, `None` once removed
    associations: Vec<Option<ModelAssociation>>,
    /// associations in the order they take turns
    line: VecDeque<usize>,
    next_request: u32,
}

impl Model {
    fn add(&mut self, config: Config, now: MonotonicTime) -> usize {
        let index = self.associations.len();
        self.associations
            .push(Some(ModelAssociation::new(config, now)));
        self.line.push_back(index);
        index
    }

    fn remove(&mut self, index: usize) {
        self.associations[index] = None;
        self.line.retain(|x| *x != index);
    }

    fn association(&mut self, index: usize) -> Option<&mut ModelAssociation> {
        self.associations.get_mut(index).and_then(Option::as_mut)
    }

    /// The `n`th association still present, wrapping around
    fn live(&self, n: usize) -> Option<usize> {
        let live: Vec<usize> = (0..self.associations.len())
            .filter(|x| self.associations[*x].is_some())
            .collect();
        if live.is_empty() {
            None
        } else {
            Some(live[n % live.len()])
        }
    }

    fn queue_request(&mut self, index: usize, task: UserTask) -> u32 {
        let id = self.next_request;
        self.next_request += 1;
        if let Some(association) = self.association(index) {
            association.requests.push_back((id, task));
        }
        id
    }

    fn reconnect(&mut self) {
        for association in self.associations.iter_mut().flatten() {
            association.start_communicating();
        }
    }

    fn take_turn(&mut self, position: usize) {
        if let Some(x) = self.line.remove(position) {
            self.line.push_back(x);
        }
    }

    fn ready(&self, now: MonotonicTime) -> Vec<Ready> {
        self.line
            .iter()
            .filter_map(|index| {
                let association = self.associations[*index].as_ref()?;
                Some(Ready {
                    assoc: *index,
                    user: !association.requests.is_empty(),
                    auto: matches!(association.clone().next(now), AssocNext::Run(_)),
                })
            })
            .collect()
    }

    /// The prediction, and the time syncs that failed to start on the way to it
    fn pick(&mut self, now: MonotonicTime) -> (Prediction, Vec<FailedStart>) {
        let mut failed_starts = Vec::new();
        loop {
            // after a failed start, the next scan starts over from the requests
            match self.scan_requests().unwrap_or_else(|| self.scan(now)) {
                Ok(prediction) => return (prediction, failed_starts),
                Err(failed) => failed_starts.push(failed),
            }
        }
    }

    /// The oldest request of the first association in line with one, which goes to the back of
    /// the line, or `None` if there's no request; a time sync fails to start for lack of a clock
    fn scan_requests(&mut self) -> Option<Result<Prediction, FailedStart>> {
        for position in 0..self.line.len() {
            let index = self.line[position];
            let Some(association) = self.association(index) else {
                continue;
            };
            let has_clock = association.config.has_clock;
            let Some((id, task)) = association.requests.pop_front() else {
                continue;
            };
            self.take_turn(position);
            if task == UserTask::TimeSync && !has_clock {
                return Some(Err(FailedStart {
                    assoc: index,
                    user: Some(id),
                }));
            }
            return Some(Ok(Prediction::Run {
                assoc: index,
                work: Work::User,
                user: Some(id),
            }));
        }
        None
    }

    /// The first association in line with work ready, or the first whose time sync fails to start
    /// for lack of a clock, which fails it and goes to the back of the line
    fn scan(&mut self, now: MonotonicTime) -> Result<Prediction, FailedStart> {
        let mut wake = None;
        for position in 0..self.line.len() {
            let index = self.line[position];
            let Some(association) = self.association(index) else {
                continue;
            };
            match association.select(now) {
                AssocNext::Run(Work::TimeSync) if !association.config.has_clock => {
                    let config = association.config;
                    association.time_sync.fail(now, &config);
                    self.take_turn(position);
                    return Err(FailedStart {
                        assoc: index,
                        user: None,
                    });
                }
                AssocNext::Run(work) => {
                    self.take_turn(position);
                    return Ok(Prediction::Run {
                        assoc: index,
                        work,
                        user: None,
                    });
                }
                AssocNext::Sleep(at) => wake = earliest(wake, at),
            }
        }

        Ok(match wake {
            Some(wake) => Prediction::Sleep(wake),
            None => Prediction::Nothing,
        })
    }
}

/// How many picks each association has waited with ready work, by class of work
#[derive(Copy, Clone, Debug)]
struct Wait {
    picks: usize,
    /// the associations ahead of it in line when it started waiting
    ahead: usize,
}

#[derive(Default)]
struct Fairness {
    /// by association, for user requests and for other work
    waits: Vec<[Option<Wait>; 2]>,
}

impl Fairness {
    /// An association with ready work is served before every association behind it in line
    /// with ready work of the same class, so it waits at most one pick per association ahead
    /// `failed_starts` are the associations whose time syncs failed to start, taking their turns
    fn check(
        &mut self,
        ready: &[Ready],
        observed: Observed,
        failed_starts: &[FailedStart],
    ) -> Result<(), TestCaseError> {
        let (picked, served) = match observed {
            Observed::Run { assoc, work } => (Some(assoc), Some(usize::from(work != Work::User))),
            Observed::NotBefore(_) | Observed::Nothing => (None, None),
        };

        for (ahead, ready) in ready.iter().enumerate() {
            if self.waits.len() <= ready.assoc {
                self.waits.resize(ready.assoc + 1, [None, None]);
            }
            for (class, is_ready) in [ready.user, ready.auto].into_iter().enumerate() {
                let wait = &mut self.waits[ready.assoc][class];
                let failed = failed_starts.iter().any(|x| x.assoc == ready.assoc);
                if !is_ready || picked == Some(ready.assoc) || failed {
                    *wait = None;
                    continue;
                }
                if served == Some(class) {
                    let wait = wait.get_or_insert(Wait { picks: 0, ahead });
                    wait.picks += 1;
                    prop_assert!(
                        wait.picks <= wait.ahead,
                        "association {} waited {:?}",
                        ready.assoc,
                        wait
                    );
                }
            }
        }
        Ok(())
    }
}

#[derive(Copy, Clone, Debug)]
enum Event {
    Advance(Duration),
    /// queue a user request on the nth association
    Request(usize, UserTask),
    /// an unsolicited response from the nth association
    Unsolicited(usize, IinBits),
    AddPoll(usize, Duration),
    /// demand the poll of the nth association, by the order added
    DemandPoll(usize, usize),
    RemovePoll(usize, usize),
}

#[derive(Clone, Debug)]
enum Op {
    /// ask for the next task; if it runs, these events happen before it completes
    Step(Vec<Event>, Outcome),
    Event(Event),
    /// advance to the deadline the scheduler last asked to sleep until
    Sleep,
    Reconnect,
    AddAssociation(Config),
    RemoveAssociation(usize),
}

/// The associations under test
struct System {
    map: AssociationMap<Clock, TestCompletions>,
    /// the master's time, which only events advance
    time: MonotonicTime,
    /// by the order added
    addresses: Vec<EndpointAddress>,
    /// poll ids by association and the order added
    polls: Vec<Vec<PollId>>,
    /// the results of the user requests, by id
    requests: Vec<Reply>,
}

/// Where the result of a user request arrives
enum Reply {
    Read(Slot<Result<(), TaskError>>),
    TimeSync(Slot<Result<(), TimeSyncError>>),
}

impl Reply {
    /// The result the requester was told, if it was, taking it
    fn take(&self) -> Option<Result<(), TimeSyncError>> {
        match self {
            Self::Read(slot) => slot.take().map(|x| x.map_err(TimeSyncError::from)),
            Self::TimeSync(slot) => slot.take(),
        }
    }
}

/// An application that has the time if it's true
struct Clock(bool);

impl ReadHandler for Clock {}

impl MasterApplication for Clock {
    type RequestReader = NoReader;
    type FileReader = NoReader;

    fn current_time(&self, _clock_time: Option<Timestamp>) -> Option<Timestamp> {
        self.0.then_some(Timestamp::new(0))
    }
}

impl System {
    fn new() -> Self {
        let time = MonotonicTime::from_elapsed(Duration::ZERO);
        Self {
            map: AssociationMap::new(),
            time,
            addresses: Vec::new(),
            polls: Vec::new(),
            requests: Vec::new(),
        }
    }

    fn add(&mut self, config: &Config, address: u16) {
        let link = EndpointAddress::try_new(address).unwrap();
        self.map
            .register(
                link,
                PhysAddr::NONE,
                config.association_config(),
                Clock(config.has_clock),
                self.now().monotonic,
            )
            .unwrap();
        self.addresses.push(link);
        self.polls.push(Vec::new());
    }

    fn now(&self) -> Now {
        Now::new(self.time, None)
    }

    /// Scan the schedule as the session does, entering the master again after each time sync
    /// that fails to start, and count those
    fn next_task(&mut self) -> (Next<AssociationTask<Clock, TestCompletions>>, usize) {
        let mut failed_starts = 0;
        loop {
            self.map.enter(self.now());
            let (dest, pending) = match self.map.next_task() {
                Next::Now(AssociationTask {
                    dest,
                    details: Task::TimeSync(pending),
                }) => (dest, pending),
                next => return (next, failed_starts),
            };
            let now = self.now();
            let association = self.map.get_mut(dest.link).ok().unwrap();
            match association.start_time_sync(now, pending) {
                Some(task) => {
                    let task = SolicitedTask::NonRead(NonReadTask::TimeSync(task));
                    let task = AssociationTask::new(dest, Task::Solicited(task));
                    return (Next::Now(task), failed_starts);
                }
                None => failed_starts += 1,
            }
        }
    }

    fn association(&mut self, index: usize) -> &mut Association<Clock, TestCompletions> {
        self.map.get_mut(self.addresses[index]).ok().unwrap()
    }

    fn queue_request(&mut self, index: usize, task: UserTask) {
        let (task, reply) = match task {
            UserTask::Read => {
                let (done, reply) = TestSink::kept();
                let read = ReadRequest::new().add_classes(Classes::all());
                let task = Task::from(SingleReadTask::Application(read, done));
                (task, Reply::Read(reply))
            }
            UserTask::TimeSync => {
                let (done, reply) = TestSink::kept();
                let task = PendingTimeSync::user(TimeSyncProcedure::DirectWriteAbsTime, done);
                (task.into(), Reply::TimeSync(reply))
            }
        };
        self.map.enqueue(self.addresses[index], task).unwrap();
        self.requests.push(reply);
    }

    fn observe(&self, next: &Next<AssociationTask<Clock, TestCompletions>>) -> Observed {
        let task = match next {
            Next::Now(task) => task,
            Next::NotBefore(at) => return Observed::NotBefore(*at),
            Next::None => return Observed::Nothing,
        };

        let assoc = self
            .addresses
            .iter()
            .position(|x| *x == task.dest.link)
            .unwrap();
        let work = match &task.details {
            Task::LinkStatus(_) => Work::KeepAlive,
            Task::Solicited(SolicitedTask::Read(read)) => match read {
                ReadTask::SingleRead(_) => Work::User,
                ReadTask::StartupIntegrity(_) => Work::Integrity,
                ReadTask::EventScan(classes) => Work::EventScan(*classes),
                ReadTask::PeriodicPoll(poll) => self.polls[assoc]
                    .iter()
                    .position(|id| id.serial() == poll.run().serial)
                    .map_or(Work::Unexpected, Work::Poll),
            },
            Task::Solicited(SolicitedTask::NonRead(NonReadTask::Auto(task))) => match task {
                AutoTask::ClearRestartBit => Work::ClearRestart,
                AutoTask::DisableUnsolicited(_) => Work::DisableUnsolicited,
                AutoTask::EnableUnsolicited(_) => Work::EnableUnsolicited,
            },
            Task::Solicited(SolicitedTask::NonRead(NonReadTask::TimeSync(task))) => {
                if task.is_auto() {
                    Work::TimeSync
                } else {
                    Work::User
                }
            }
            Task::Solicited(_) | Task::TimeSync(_) | Task::NoResponse(_) => Work::Unexpected,
        };
        Observed::Run { assoc, work }
    }

    /// Complete the task the way the session does, for this outcome
    fn complete(
        &mut self,
        task: AssociationTask<Clock, TestCompletions>,
        outcome: &Outcome,
    ) -> Result<(), TestCaseError> {
        let now = self.now();
        let Ok(association) = self.map.get_mut(task.dest.link) else {
            task.details
                .on_task_error(TaskErrorDetail::NoSuchAssociation(task.dest.link));
            return Ok(());
        };
        let answer = match outcome {
            Outcome::Timeout => {
                fail_running(association, task.details, TaskErrorDetail::ResponseTimeout);
                return Ok(());
            }
            Outcome::Answer(answer) => answer,
        };

        association.on_link_activity(now);
        let iin = answer.iin.iin();
        match task.details {
            Task::LinkStatus(Some(done)) => done.complete(Ok(())),
            Task::LinkStatus(None) => {}
            Task::Solicited(SolicitedTask::Read(read)) => {
                association.process_iin(iin);
                // a response with events delivers their values
                let mut outcome = ReadOutcome::default();
                outcome.add(
                    iin,
                    Delivered {
                        values: answer.events,
                        events: answer.events,
                    },
                    ReadAction::Continue,
                );
                match outcome.result(&read) {
                    Ok(()) => {
                        let events = outcome.events_without_request_errors();
                        association.complete_read(read, events);
                    }
                    Err(err) => association.fail_read(read, err),
                }
            }
            Task::Solicited(SolicitedTask::NonRead(task)) => {
                association.process_iin(iin);
                if iin.has_bad_request_error() {
                    association.fail_non_read(task, TaskErrorDetail::RejectedByIin2(iin));
                } else {
                    let fragment = ResponseHeader::solicited(Sequence::default(), iin).to_bytes();
                    let response = parse_response(&fragment);
                    // the session's dispatch for the tasks here, which need no callback
                    let responded = match task {
                        NonReadTask::Auto(task) => {
                            let result = task.check_response(response);
                            association.complete_auto_task(task, result);
                            Ok(None)
                        }
                        NonReadTask::TimeSync(task) => {
                            association.respond_time_sync(now, task, response)
                        }
                        _ => return Err(TestCaseError::fail("a task needs a callback")),
                    };
                    // every automatic task and the time sync procedure used here take one request
                    if let Ok(Some(_)) = responded {
                        return Err(TestCaseError::fail("a task took a second request"));
                    }
                }
            }
            Task::TimeSync(_) => return Err(TestCaseError::fail("a time sync didn't start")),
            Task::NoResponse(task) => task.on_task_error(TaskErrorDetail::ResponseTimeout),
        }
        Ok(())
    }
}

/// The response `fragment` holds
fn parse_response(fragment: &[u8]) -> Response<'_> {
    ParsedFragment::parse(ParseOptions::default(), fragment)
        .unwrap()
        .to_response()
        .unwrap()
}

/// Fail a task that ran, the way the session does for its kind
fn fail_running(
    association: &mut Association<Clock, TestCompletions>,
    task: Task<Clock, TestCompletions>,
    err: TaskErrorDetail,
) {
    match task {
        Task::Solicited(SolicitedTask::Read(task)) => association.fail_read(task, err),
        Task::Solicited(SolicitedTask::NonRead(task)) => association.fail_non_read(task, err),
        task => task.on_task_error(err),
    }
}

/// Apply an event to the model and the associations
fn apply(model: &mut Model, system: &mut System, mut running: Option<&mut Running>, event: Event) {
    let now = system.now();
    match event {
        Event::Advance(delay) => system.time = system.time.saturating_add(delay),
        Event::Request(n, task) => {
            if let Some(index) = model.live(n) {
                model.queue_request(index, task);
                system.queue_request(index, task);
            }
        }
        Event::Unsolicited(n, iin) => {
            if let Some(index) = model.live(n) {
                if let Some(association) = model.association(index) {
                    association.received(now.monotonic);
                    association.observe_iin(iin);
                }
                if let Some(running) = running.as_deref_mut() {
                    if running.assoc == index && iin.restart {
                        running.restart_seen = true;
                    }
                }
                let association = system.association(index);
                association.on_link_activity(now);
                association.process_iin(iin.iin());
            }
        }
        Event::AddPoll(n, period) => {
            if let Some(index) = model.live(n) {
                if let Some(association) = model.association(index) {
                    let period = period.max(Period::MIN);
                    association.polls.push(Some(ModelPoll {
                        period,
                        next: now.monotonic.saturating_add(period),
                    }));
                }
                let id = system
                    .map
                    .add_poll(
                        system.addresses[index],
                        ReadRequest::new().add_classes(Classes::all()).into(),
                        Period::saturating(period),
                        now.monotonic,
                    )
                    .ok()
                    .unwrap();
                system.polls[index].push(id);
            }
        }
        Event::DemandPoll(n, poll) => {
            let Some(index) = model.live(n) else {
                return;
            };
            if system.polls[index].is_empty() {
                return;
            }
            let poll = poll % system.polls[index].len();
            if let Some(Some(model_poll)) =
                model.association(index).and_then(|x| x.polls.get_mut(poll))
            {
                model_poll.next = now.monotonic;
                if let Some(running) = running {
                    if running.assoc == index && running.work == Work::Poll(poll) {
                        running.poll_demanded = true;
                    }
                }
            }
            // a removed poll isn't found
            let _: Result<(), PollErrorDetail> = system.map.demand_poll(system.polls[index][poll]);
        }
        Event::RemovePoll(n, poll) => {
            let Some(index) = model.live(n) else {
                return;
            };
            if system.polls[index].is_empty() {
                return;
            }
            let poll = poll % system.polls[index].len();
            if let Some(association) = model.association(index) {
                association.polls[poll] = None;
            }
            // a removed poll isn't found
            let _: Result<(), PollErrorDetail> = system.map.remove_poll(system.polls[index][poll]);
        }
    }
}

#[derive(Clone, Debug)]
struct Case {
    associations: Vec<Config>,
    /// link addresses, in the order associations are added
    addresses: Vec<u16>,
    ops: Vec<Op>,
}

fn run(case: Case) -> Result<(), TestCaseError> {
    let _bound = WallClockBound::new();
    let mut model = Model::default();
    let mut system = System::new();
    let mut fairness = Fairness::default();
    let mut wake = None;

    for config in &case.associations {
        system.add(config, case.addresses[model.associations.len()]);
        model.add(*config, system.time);
    }

    for op in &case.ops {
        match op {
            Op::Step(events, outcome) => {
                let now = system.time;
                let ready = model.ready(now);
                let (prediction, failed_starts) = model.pick(now);
                let (next, failed) = system.next_task();
                prop_assert_eq!(failed, failed_starts.len());
                let observed = system.observe(&next);
                prop_assert!(
                    prediction.accepts(now, observed),
                    "expected {:?}, observed {:?}",
                    prediction,
                    observed
                );
                fairness.check(&ready, observed, &failed_starts)?;
                for id in failed_starts.iter().filter_map(|x| x.user) {
                    // the requester of a time sync that failed to start was told
                    let reply = system.requests[usize::try_from(id)?].take();
                    let no_time = TimeSyncError::from(TaskErrorDetail::SystemTimeNotAvailable);
                    prop_assert_eq!(reply, Some(Err(no_time)));
                }

                match (next, prediction) {
                    (Next::Now(task), Prediction::Run { assoc, work, user }) => {
                        let mut running = Running {
                            assoc,
                            work,
                            user,
                            poll_demanded: false,
                            restart_seen: false,
                        };
                        for event in events {
                            apply(&mut model, &mut system, Some(&mut running), *event);
                        }
                        let now = system.time;
                        if let Some(association) = model.association(running.assoc) {
                            association.complete(&running, outcome, now);
                        }
                        system.complete(task, outcome)?;
                        // the next task may be looked for later: what this one left counts from now
                        system.map.enter(system.now());
                        system.map.schedule_ended();
                        if let Some(id) = running.user {
                            // the request the model expected is the one that ran
                            let reply = system.requests[usize::try_from(id)?].take();
                            prop_assert!(reply.is_some(), "user request {} didn't run", id);
                        }
                    }
                    (next, _) => {
                        if let Next::NotBefore(at) = next {
                            wake = Some(at);
                        }
                        for event in events {
                            apply(&mut model, &mut system, None, *event);
                        }
                    }
                }
            }
            Op::Event(event) => apply(&mut model, &mut system, None, *event),
            Op::Sleep => {
                if let Some(at) = wake.take() {
                    if at > system.time {
                        system.time = at;
                    }
                }
            }
            Op::Reconnect => {
                model.reconnect();
                #[cfg(feature = "std")]
                let lost = TaskErrorDetail::Io(crate::util::end::IoFault::from(
                    std::io::ErrorKind::ConnectionReset,
                ));
                #[cfg(not(feature = "std"))]
                let lost = TaskErrorDetail::from(crate::util::end::EndReason::Disconnected);
                system.map.end_session(lost);
            }
            Op::AddAssociation(config) => {
                if let Some(address) = case.addresses.get(model.associations.len()) {
                    system.add(config, *address);
                    model.add(*config, system.time);
                }
            }
            Op::RemoveAssociation(n) => {
                if let Some(index) = model.live(*n) {
                    model.remove(index);
                    system.map.remove(system.addresses[index]);
                }
            }
        }
    }

    Ok(())
}

const MAX_ASSOCIATIONS: u16 = 6;

fn millis(choices: &'static [u64]) -> impl Strategy<Value = Duration> {
    prop::sample::select(choices).prop_map(Duration::from_millis)
}

fn config() -> impl Strategy<Value = Config> {
    (
        (
            any::<bool>(),
            any::<bool>(),
            any::<bool>(),
            any::<bool>(),
            prop::bool::weighted(0.75),
            any::<bool>(),
        ),
        (any::<bool>(), any::<bool>(), any::<bool>()),
        prop_oneof![
            2 => Just(None),
            1 => Just(Some(Period::MIN)),
            2 => millis(&[3000, 5000]).prop_map(Some),
        ],
        millis(&[1, 1000, 2000]),
        millis(&[1000, 4000, 10000]),
    )
        .prop_map(
            |(
                (
                    disable_unsolicited,
                    enable_unsolicited,
                    integrity,
                    time_sync,
                    has_clock,
                    integrity_on_overflow,
                ),
                (class1, class2, class3),
                keep_alive,
                retry_min,
                retry_max,
            )| Config {
                disable_unsolicited,
                enable_unsolicited,
                integrity,
                time_sync,
                has_clock,
                integrity_on_overflow,
                event_scan: EventClasses::new(class1, class2, class3),
                keep_alive,
                retry_min: retry_min.min(retry_max),
                retry_max: retry_min.max(retry_max),
            },
        )
}

fn iin() -> impl Strategy<Value = IinBits> {
    let bit = || prop::bool::weighted(0.2);
    (
        (bit(), bit(), bit(), bit(), bit(), bit()),
        prop_oneof![6 => Just(None), 1 => (0u8..3).prop_map(Some)],
        prop::bool::weighted(0.1),
    )
        .prop_map(
            |((restart, need_time, class1, class2, class3, overflow), reject, config_corrupt)| {
                IinBits {
                    restart,
                    need_time,
                    class1,
                    class2,
                    class3,
                    overflow,
                    reject,
                    config_corrupt,
                }
            },
        )
}

fn event() -> impl Strategy<Value = Event> {
    let assoc = 0..usize::from(MAX_ASSOCIATIONS);
    prop_oneof![
        3 => millis(&[0, 500, 1000, 2000, 3000, 5000, 10000]).prop_map(Event::Advance),
        2 => (assoc.clone(), user_task()).prop_map(|(n, task)| Event::Request(n, task)),
        3 => (assoc.clone(), iin()).prop_map(|(n, iin)| Event::Unsolicited(n, iin)),
        2 => (assoc.clone(), millis(&[0, 1000, 2000, 5000]))
            .prop_map(|(n, period)| Event::AddPoll(n, period)),
        2 => (assoc.clone(), 0..4usize).prop_map(|(n, poll)| Event::DemandPoll(n, poll)),
        1 => (assoc, 0..4usize).prop_map(|(n, poll)| Event::RemovePoll(n, poll)),
    ]
}

fn user_task() -> impl Strategy<Value = UserTask> {
    prop_oneof![3 => Just(UserTask::Read), 1 => Just(UserTask::TimeSync)]
}

fn outcome() -> impl Strategy<Value = Outcome> {
    prop_oneof![
        1 => Just(Outcome::Timeout),
        3 => (iin(), any::<bool>()).prop_map(|(iin, events)| Outcome::Answer(Answer { iin, events })),
    ]
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        10 => (prop::collection::vec(event(), 0..3), outcome())
            .prop_map(|(events, outcome)| Op::Step(events, outcome)),
        4 => event().prop_map(Op::Event),
        3 => Just(Op::Sleep),
        1 => Just(Op::Reconnect),
        1 => config().prop_map(Op::AddAssociation),
        1 => (0..usize::from(MAX_ASSOCIATIONS)).prop_map(Op::RemoveAssociation),
    ]
}

fn case() -> impl Strategy<Value = Case> {
    (
        prop::collection::vec(config(), 1..=3),
        Just((1..=MAX_ASSOCIATIONS).collect::<Vec<u16>>()).prop_shuffle(),
        prop::collection::vec(op(), 1..=40),
    )
        .prop_map(|(associations, addresses, ops)| Case {
            associations,
            addresses,
            ops,
        })
}

proptest! {
    #![proptest_config(crate::util::test_support::proptest_config(256))]

    #[test]
    fn next_task_follows_the_scheduling_model(case in case()) {
        run(case)?;
    }
}

#[test]
fn sleeps_past_a_failed_time_sync_held_up_by_a_failed_integrity_scan() {
    let success = Outcome::Answer(Answer {
        iin: IinBits::default(),
        events: false,
    });
    let need_time = IinBits {
        need_time: true,
        ..IinBits::default()
    };
    let case = Case {
        associations: vec![Config {
            integrity: true,
            time_sync: true,
            ..quiet_config()
        }],
        addresses: vec![1],
        ops: vec![
            Op::Event(Event::Unsolicited(0, need_time)),
            // the time sync fails, then the integrity scan fails later, so it retries later
            Op::Step(Vec::new(), Outcome::Timeout),
            Op::Step(
                vec![Event::Advance(Duration::from_millis(500))],
                Outcome::Timeout,
            ),
            // the channel sleeps until the integrity scan retries, not until the time sync does
            Op::Step(Vec::new(), Outcome::Timeout),
            Op::Sleep,
            Op::Step(Vec::new(), success),
            Op::Step(Vec::new(), success),
        ],
    };
    run(case).unwrap();
}

fn quiet_config() -> Config {
    Config {
        disable_unsolicited: false,
        enable_unsolicited: false,
        integrity: false,
        time_sync: false,
        has_clock: true,
        integrity_on_overflow: false,
        event_scan: EventClasses::none(),
        keep_alive: None,
        retry_min: Duration::from_secs(1),
        retry_max: Duration::from_secs(4),
    }
}

#[test]
fn model_rejects_a_failed_time_sync_ahead_of_the_integrity_scan() {
    let now = MonotonicTime::from_elapsed(Duration::from_secs(100));
    let mut model = Model::default();
    let index = model.add(
        Config {
            integrity: true,
            time_sync: true,
            ..quiet_config()
        },
        now,
    );
    let association = model.association(index).unwrap();
    association.time_sync = Auto::Retry {
        failures: 1,
        at: now,
    };

    let (prediction, _) = model.pick(now);
    assert_eq!(
        prediction,
        Prediction::Run {
            assoc: index,
            work: Work::Integrity,
            user: None
        }
    );
    assert!(!prediction.accepts(
        now,
        Observed::Run {
            assoc: index,
            work: Work::TimeSync
        }
    ));
}

#[test]
fn model_rejects_a_poll_held_up_by_a_failed_integrity_scan_but_not_by_a_failed_time_sync() {
    let now = MonotonicTime::from_elapsed(Duration::from_secs(100));
    let retry = now.saturating_add(Duration::from_secs(1));
    let mut model = Model::default();
    let index = model.add(
        Config {
            integrity: true,
            time_sync: true,
            ..quiet_config()
        },
        now,
    );
    let association = model.association(index).unwrap();
    association.polls.push(Some(ModelPoll {
        period: Duration::from_secs(5),
        next: now,
    }));
    let poll = Observed::Run {
        assoc: index,
        work: Work::Poll(0),
    };

    association.integrity = Auto::Retry {
        failures: 1,
        at: retry,
    };
    let (prediction, _) = model.pick(now);
    assert_eq!(prediction, Prediction::Sleep(retry));
    assert!(!prediction.accepts(now, poll));

    let association = model.association(index).unwrap();
    association.integrity = Auto::Idle;
    association.time_sync = Auto::Retry {
        failures: 1,
        at: retry,
    };
    let (prediction, _) = model.pick(now);
    assert!(prediction.accepts(now, poll));
    assert!(!prediction.accepts(now, Observed::NotBefore(retry)));
}

#[test]
fn model_rejects_waking_for_a_failed_time_sync_held_up_by_a_failed_integrity_scan() {
    let now = MonotonicTime::from_elapsed(Duration::from_secs(100));
    let time_sync_retry = now.saturating_add(Duration::from_secs(1));
    let integrity_retry = now.saturating_add(Duration::from_secs(2));
    let mut model = Model::default();
    let index = model.add(
        Config {
            integrity: true,
            time_sync: true,
            ..quiet_config()
        },
        now,
    );
    let association = model.association(index).unwrap();
    association.time_sync = Auto::Retry {
        failures: 1,
        at: time_sync_retry,
    };
    association.integrity = Auto::Retry {
        failures: 1,
        at: integrity_retry,
    };

    let (prediction, _) = model.pick(now);
    assert_eq!(prediction, Prediction::Sleep(integrity_retry));
    assert!(!prediction.accepts(now, Observed::NotBefore(time_sync_retry)));
}

#[test]
fn retry_delays_double_from_the_minimum_up_to_the_maximum() {
    let config = quiet_config();
    let delays: Vec<u64> = (1..=5)
        .map(|failures| config.retry_delay(failures).as_secs())
        .collect();
    assert_eq!(delays, [1, 2, 4, 4, 4]);
}
