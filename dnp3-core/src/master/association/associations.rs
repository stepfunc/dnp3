// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::driver::PhysAddr;
use crate::master::AssociationError;
use crate::master::ReadRequest;
use alloc::vec::Vec;
use core::time::Duration;

use xxhash_rust::xxh64::xxh64;

use super::AssociationConfig;
use crate::app::EventClasses;
use crate::app::Timestamp;
use crate::app::response::parse::Response;
use crate::app::{ExponentialBackOff, FunctionCode, RetryStrategy};
use crate::app::{Iin, ResponseHeader};
use crate::app::{Period, Sequence};
use crate::link::EndpointAddress;
use crate::master::completion::Completions;
use crate::master::error::{
    AssociationErrorDetail, PollErrorDetail, TaskError, TaskErrorDetail, TimeSyncErrorDetail,
};
use crate::master::extract::{Delivered, ProcessableResponse, extract_measurements};
use crate::master::poll::{ActivePoll, PollId, PollMap, PollRun};
use crate::master::request::{Classes, PollRequest, TimeSyncProcedure};
use crate::master::tasks::auto::AutoTask;
use crate::master::tasks::time::PendingTimeSync;
use crate::master::tasks::{AssociationTask, ReadTask, Task};
use crate::master::{MasterApplication, ReadAction, ReadType, TaskType};
use crate::transport::FragmentAddr;
use crate::util::bounded::{BoundedQueue, Full};
use crate::util::clock::{MonotonicTime, Now};
use crate::util::vec_map::VecMap;

#[derive(Clone, Debug)]
pub(crate) enum AutoTaskState {
    /// The task doesn't need to be scheduled (because it was completed or not required)
    Idle,
    /// The task needs to run
    Pending,
    /// The task failed and is waiting for retry
    Failed(ExponentialBackOff, MonotonicTime),
}

impl AutoTaskState {
    fn is_idle(&self) -> bool {
        matches!(self, Self::Idle)
    }

    /// True if the task still has to run: now, or after a failure once its backoff ends
    fn is_active(&self) -> bool {
        !self.is_idle()
    }

    /// Create a `Next<Scheduled>`, given the time it is `now`
    fn create_next_task<B: FnOnce() -> Scheduled>(
        &self,
        now: MonotonicTime,
        builder: B,
    ) -> Next<Scheduled> {
        match self {
            Self::Idle => Next::None,
            Self::Pending => Next::Now(builder()),
            Self::Failed(_, next) => {
                if now >= *next {
                    Next::Now(builder())
                } else {
                    Next::NotBefore(*next)
                }
            }
        }
    }

    /// Demand an execution of the task, returns true if the task was
    /// idle and this call changed the state to 'pending'
    fn demand(&mut self) -> bool {
        if self.is_idle() {
            *self = Self::Pending;
            true
        } else {
            false
        }
    }

    /// The task was accomplished
    fn done(&mut self) {
        *self = Self::Idle;
    }

    /// The task was accomplished, but needs to run again
    fn again(&mut self) {
        *self = Self::Pending;
    }

    /// The task failed and needs rescheduling
    fn failure(&mut self, retry_strategy: RetryStrategy, now: MonotonicTime) {
        match self {
            Self::Failed(backoff, retry_at) => {
                *retry_at = now.saturating_add(backoff.on_failure());
            }
            Self::Idle | Self::Pending => {
                let mut backoff = ExponentialBackOff::new(retry_strategy);
                let delay = backoff.on_failure();
                *self = Self::Failed(backoff, now.saturating_add(delay));
            }
        }
    }
}

/// An automatic task that only starts once the outstation's restart is cleared
#[derive(Copy, Clone)]
enum AfterRestart {
    IntegrityScan,
    EnableUnsolicited,
}

#[derive(Debug)]
pub(crate) struct TaskStates {
    disable_unsolicited: AutoTaskState,
    integrity_scan: AutoTaskState,
    enabled_unsolicited: AutoTaskState,
    clear_restart_iin: AutoTaskState,
    time_sync: AutoTaskState,
    event_scan: AutoTaskState,
}

impl TaskStates {
    pub(crate) fn new() -> Self {
        Self {
            disable_unsolicited: AutoTaskState::Pending,
            integrity_scan: AutoTaskState::Pending,
            enabled_unsolicited: AutoTaskState::Pending,
            clear_restart_iin: AutoTaskState::Idle,
            time_sync: AutoTaskState::Idle,
            event_scan: AutoTaskState::Idle,
        }
    }

    pub(crate) fn reset(&mut self) {
        *self = Self::new();
    }

    fn state_mut(&mut self, task: &AutoTask) -> &mut AutoTaskState {
        match task {
            AutoTask::ClearRestartBit => &mut self.clear_restart_iin,
            AutoTask::EnableUnsolicited(_) => &mut self.enabled_unsolicited,
            AutoTask::DisableUnsolicited(_) => &mut self.disable_unsolicited,
        }
    }

    fn on_restart_iin(&mut self) {
        self.clear_restart_iin.demand();
        self.integrity_scan.demand();
        self.enabled_unsolicited.demand();
    }

    /// Complete the integrity scan or `ENABLE_UNSOLICITED`, returning true if the run counts.
    ///
    /// Both only start once the outstation's restart is cleared, so if it reports a restart that
    /// isn't cleared yet when one of them completes, it restarted while the task ran: the run is
    /// void, and the task runs again as part of the post-restart sequence.
    fn complete_after_restart(&mut self, task: AfterRestart) -> bool {
        let restarted = self.clear_restart_iin.is_active();
        let state = match task {
            AfterRestart::IntegrityScan => &mut self.integrity_scan,
            AfterRestart::EnableUnsolicited => &mut self.enabled_unsolicited,
        };
        if restarted {
            state.again();
        } else {
            state.done();
        }
        !restarted
    }

    fn on_success(&mut self, task: &AutoTask) {
        match task {
            AutoTask::EnableUnsolicited(_) => {
                self.complete_after_restart(AfterRestart::EnableUnsolicited);
            }
            AutoTask::ClearRestartBit | AutoTask::DisableUnsolicited(_) => {
                self.state_mut(task).done()
            }
        }
    }

    /// The next automatic task, and when a failed time sync that's behind it in the order retries
    fn next(
        &self,
        now: MonotonicTime,
        config: &AssociationConfig,
        events_to_scan: EventClasses,
    ) -> (Next<Scheduled>, Option<MonotonicTime>) {
        // up to the integrity scan, a task that has to run holds up everything after it, a failed
        // time sync's retry included
        let next = if self.clear_restart_iin.is_active() {
            self.clear_restart_iin
                .create_next_task(now, || Scheduled::Auto(AutoTask::ClearRestartBit))
        } else if config.disable_unsol_classes.any() && self.disable_unsolicited.is_active() {
            self.disable_unsolicited.create_next_task(now, || {
                Scheduled::Auto(AutoTask::DisableUnsolicited(config.disable_unsol_classes))
            })
        } else if let (AutoTaskState::Pending, Some(procedure)) =
            (&self.time_sync, config.auto_time_sync)
        {
            // the time sync goes before the integrity scan (IEEE 1815-2012 5.1.1.1.2 and
            // 5.1.1.2), unless it failed: then it retries after the scan
            Next::Now(Scheduled::TimeSync(procedure))
        } else if config.startup_integrity_classes.any() && self.integrity_scan.is_active() {
            self.integrity_scan.create_next_task(now, || {
                Scheduled::StartupIntegrity(config.startup_integrity_classes)
            })
        } else {
            return self.after_integrity_scan(now, config, events_to_scan);
        };
        (next, None)
    }

    /// The tasks after the integrity scan, and when a failed time sync retries: it goes first
    /// once its backoff ends, and doesn't hold up anything while it waits
    fn after_integrity_scan(
        &self,
        now: MonotonicTime,
        config: &AssociationConfig,
        events_to_scan: EventClasses,
    ) -> (Next<Scheduled>, Option<MonotonicTime>) {
        let time_sync = config.auto_time_sync.map(|procedure| {
            self.time_sync
                .create_next_task(now, || Scheduled::TimeSync(procedure))
        });
        let retry = match time_sync {
            Some(Next::Now(task)) => return (Next::Now(task), None),
            Some(Next::NotBefore(retry)) => Some(retry),
            Some(Next::None) | None => None,
        };

        let next = if config.enable_unsol_classes.any() && self.enabled_unsolicited.is_active() {
            self.enabled_unsolicited.create_next_task(now, || {
                Scheduled::Auto(AutoTask::EnableUnsolicited(config.enable_unsol_classes))
            })
        } else if events_to_scan.any() {
            self.event_scan
                .create_next_task(now, || Scheduled::EventScan(events_to_scan))
        } else {
            Next::None
        };
        (next, retry)
    }
}

#[derive(Debug, Copy, Clone, PartialEq)]
pub(crate) struct LastUnsolFragment {
    header: ResponseHeader,
    hash: u64,
}

impl LastUnsolFragment {
    fn new(response: &Response) -> Self {
        Self {
            header: response.header,
            hash: xxh64(response.raw_objects, 0),
        }
    }
}

/// What the master does with an unsolicited response
pub(crate) enum Unsolicited<'a> {
    /// neither delivered nor confirmed
    Ignored,
    /// a repeat of the last one, confirmed but not delivered again
    Duplicate,
    /// delivered, then remembered
    New(LastUnsolFragment, ProcessableResponse<'a>),
}

/// A task the schedule chose, before its association builds it
///
/// The schedule's policy and timers don't depend on the application: they choose one of these,
/// and only building the task does.
enum Scheduled {
    Auto(AutoTask),
    StartupIntegrity(Classes),
    EventScan(EventClasses),
    TimeSync(TimeSyncProcedure),
    Poll(ActivePoll),
    LinkStatus,
}

impl Scheduled {
    fn into_task<A: MasterApplication, S: Completions>(self) -> Task<A, S> {
        match self {
            Self::Auto(task) => task.wrap(),
            Self::StartupIntegrity(classes) => ReadTask::StartupIntegrity(classes).wrap(),
            Self::EventScan(classes) => ReadTask::EventScan(classes).wrap(),
            Self::TimeSync(procedure) => Task::TimeSync(PendingTimeSync::auto(procedure)),
            Self::Poll(poll) => ReadTask::PeriodicPoll(poll).wrap(),
            // a keep-alive, which no one waits for
            Self::LinkStatus => Task::LinkStatus(None),
        }
    }
}

/// A logical connection between a master and an outstation
/// as defined by the DNP3 standard. A master manages requests
/// and responses for multiple associations (i.e. multi-drop).
pub(crate) struct Association<A: MasterApplication, S: Completions> {
    address: FragmentAddr,
    seq: Sequence,
    last_unsol_frag: Option<LastUnsolFragment>,
    /// the user requests waiting to run, allocated once at the configured maximum
    request_queue: BoundedQueue<Task<A, S>>,
    auto_tasks: TaskStates,
    app: A,
    config: AssociationConfig,
    polls: PollMap,
    next_link_status_deadline: Option<MonotonicTime>,
    startup_integrity_done: bool,
    events_available: EventClasses,
    /// what the last task left to schedule when it ended, until the master looks for the next
    reschedule: Option<Reschedule>,
}

#[cfg_attr(feature = "blocking", maybe_async::must_be_sync)]
impl<A: MasterApplication, S: Completions> Association<A, S> {
    /// An association whose keep-alive timer starts at `now`
    pub(crate) fn new(
        address: FragmentAddr,
        config: AssociationConfig,
        app: A,
        now: MonotonicTime,
    ) -> Self {
        Self {
            address,
            seq: Sequence::default(),
            last_unsol_frag: None,
            request_queue: BoundedQueue::new(config.max_queued_user_requests.get().into()),
            auto_tasks: TaskStates::new(),
            app,
            polls: PollMap::new(),
            next_link_status_deadline: config.keep_alive.map(|period| period.deadline(now)),
            startup_integrity_done: false,
            events_available: EventClasses::none(),
            reschedule: None,
            config,
        }
    }

    /// Where the association's requests go
    pub(crate) fn dest(&self) -> FragmentAddr {
        self.address
    }

    /// Fail the queued requests, in the order they were queued
    fn fail_queued_requests(&mut self, err: TaskErrorDetail) {
        while let Some(task) = self.request_queue.pop_front() {
            task.on_task_error(err);
        }
    }

    fn reset(&mut self, err: TaskErrorDetail) {
        self.fail_queued_requests(err);

        // Reset the auto tasks
        self.auto_tasks.reset();
        self.startup_integrity_done = false;

        // Clear last unsolicited fragment
        self.last_unsol_frag = None;
    }

    /// The time to synchronize the outstation to: the clock's wall time, as the application has it
    pub(crate) fn get_system_time(&self, clock_time: Option<Timestamp>) -> Option<Timestamp> {
        self.app.current_time(clock_time)
    }

    /// Schedule what the last task left when it ended, counted from `now`
    fn schedule_ended(&mut self, now: Now) {
        let state = match self.reschedule.take() {
            None => return,
            Some(Reschedule::Poll(run)) => return self.polls.complete(run, now.monotonic),
            Some(Reschedule::Integrity) => &mut self.auto_tasks.integrity_scan,
            Some(Reschedule::Events) => &mut self.auto_tasks.event_scan,
            Some(Reschedule::TimeSync) => &mut self.auto_tasks.time_sync,
            Some(Reschedule::Auto(task)) => self.auto_tasks.state_mut(&task),
        };
        state.failure(self.config.auto_tasks_retry_strategy, now.monotonic);
    }

    /// Leave `what` to schedule when the master looks for the next task
    pub(crate) fn reschedule(&mut self, what: Reschedule) {
        self.reschedule = Some(what);
    }

    /// Disable the periodic poll of `run`, whose request can't be formatted, so it can't be run
    pub(crate) fn disable_poll(&mut self, run: PollRun) {
        error!(
            "disabling poll {} of association {}: its request can't be formatted",
            run.serial, self.address.link
        );
        self.polls.disable(run);
    }

    /// How long to wait for a response to a request
    pub(crate) fn response_timeout(&self) -> Period {
        self.config.response_timeout
    }

    pub(crate) fn seq(&self) -> Sequence {
        self.seq
    }
    pub(crate) fn advance_seq(&mut self) {
        self.seq.increment();
    }

    pub(crate) fn is_integrity_complete(&self) -> bool {
        !self.config.startup_integrity_classes.any() || self.startup_integrity_done
    }

    pub(crate) fn process_iin(&mut self, iin: Iin) {
        if iin.iin1.device_restart() {
            self.on_restart_iin_observed()
        }
        if iin.iin1.need_time() {
            self.on_need_time_observed();
        }
        if iin.iin2.event_buffer_overflow() {
            self.on_event_buffer_overflow_observed();
        }

        // Check events
        self.events_available.class1 = iin.iin1.class_1_events();
        self.events_available.class2 = iin.iin1.class_2_events();
        self.events_available.class3 = iin.iin1.class_3_events();
        if self.events_to_scan().any() && self.auto_tasks.event_scan.demand() {
            info!("scheduled auto event scan");
        }
    }

    pub(crate) fn on_restart_iin_observed(&mut self) {
        if self.auto_tasks.clear_restart_iin.is_idle() {
            warn!("device restart detected (address == {})", self.address.link);
            self.auto_tasks.on_restart_iin();
            self.startup_integrity_done = false;
        }
    }

    pub(crate) fn on_need_time_observed(&mut self) {
        self.auto_tasks.time_sync.demand();
    }

    pub(crate) fn on_event_buffer_overflow_observed(&mut self) {
        if self.config.auto_integrity_scan_on_buffer_overflow
            && self.auto_tasks.integrity_scan.demand()
        {
            info!("event buffer overflow detected, queuing integrity scan");
        }
    }

    pub(crate) fn on_integrity_scan_complete(&mut self) {
        if self
            .auto_tasks
            .complete_after_restart(AfterRestart::IntegrityScan)
        {
            self.startup_integrity_done = true;
        }
    }

    /// The classes with events available that the automatic event scan reads
    fn events_to_scan(&self) -> EventClasses {
        self.events_available & self.config.event_scan_on_events_available
    }

    /// Complete the event scan, given whether it returned events without an IIN2 request error
    pub(crate) fn on_event_scan_complete(&mut self, events_without_request_errors: bool) {
        // the scan's own response can report that more events remain. It only runs again at once
        // if it read some and the outstation didn't reject it, so an outstation that keeps
        // reporting events without returning any can't make the master scan back to back
        if events_without_request_errors && self.events_to_scan().any() {
            self.auto_tasks.event_scan.again();
        } else {
            self.auto_tasks.event_scan.done();
        }
    }

    pub(crate) fn on_auto_task_success(&mut self, task: &AutoTask) {
        self.auto_tasks.on_success(task);
    }

    pub(crate) fn on_time_sync_success(&mut self) {
        self.auto_tasks.time_sync.done();
    }

    pub(crate) fn on_time_sync_failure(&mut self, err: TimeSyncErrorDetail) {
        warn!("auto time sync failed: {err}");
        self.reschedule(Reschedule::TimeSync);
    }

    pub(crate) fn on_link_activity(&mut self, now: Now) {
        self.next_link_status_deadline = self
            .config
            .keep_alive
            .map(|period| period.deadline(now.monotonic))
    }

    /// Decide what to do with an unsolicited response, before any callback
    pub(crate) fn accept_unsolicited<'a>(&self, response: &Response<'a>) -> Unsolicited<'a> {
        // Accept the fragment only if the startup sequence was completed or if it's a null response.
        //
        // Now here's the deal. According to TB2015-002a, we should also ignore null responses without
        // the DEVICE_RESTART (IIN1.7) bit set. But this creates a timeout race. Imagine you're a master
        // that disconnected from an outstation. When the master reconnects to the outstation, it will try
        // to perform an integrity poll, but the outstation might send an unsolicited null response without
        // IIN1.7 (cause it haven't restarted!). If the master ignores it, the outstation will wait until
        // the unsolicited confirm times out then send the deferred read response. This might elapse the
        // master timeout and here we go, we're now in the same situation as a video call with a 3 seconds
        // lag, each waiting for the other to talk, but end up talking at the same time.
        if !self.is_integrity_complete() && !response.raw_objects.is_empty() {
            warn!("ignoring unsolicited response received before the end of the startup procedure");
            return Unsolicited::Ignored;
        }

        let new_frag = LastUnsolFragment::new(response);

        // Ignore repeat
        if self.last_unsol_frag == Some(new_frag) {
            warn!("ignoring duplicate unsolicited response");
            return Unsolicited::Duplicate; // still want to send confirmation if requested
        }

        // An invalid response isn't confirmed or remembered, so the outstation's retry isn't
        // taken for a duplicate
        match ProcessableResponse::new(response.objects) {
            Ok(objects) => Unsolicited::New(new_frag, objects),
            Err(err) => {
                warn!("discarding unsolicited response: {err}");
                Unsolicited::Ignored
            }
        }
    }

    pub(crate) async fn handle_unsolicited_response(&mut self, response: &Response<'_>) -> bool {
        let seq = response.header.control.seq;
        let (new_frag, objects) = match self.accept_unsolicited(response) {
            Unsolicited::Ignored => return false,
            Unsolicited::Duplicate => {
                self.app.on_unsolicited_response(true, seq);
                return true;
            }
            Unsolicited::New(new_frag, objects) => (new_frag, objects),
        };

        // the handler can't end an unsolicited response, so what it would do next is ignored
        let _: (Delivered, ReadAction) = extract_measurements(
            ReadType::Unsolicited,
            response.header,
            objects,
            &mut self.app,
        )
        .await;

        // remembered only once delivered, so if delivery stops part way, the outstation's retry
        // is delivered again rather than taken for a duplicate
        self.last_unsol_frag = Some(new_frag);
        self.app.on_unsolicited_response(false, seq);
        true
    }

    pub(crate) async fn handle_read_response(
        &mut self,
        read_type: ReadType,
        header: ResponseHeader,
        objects: ProcessableResponse<'_>,
    ) -> (Delivered, ReadAction) {
        extract_measurements(read_type, header, objects, &mut self.app).await
    }

    pub(crate) fn notify_task_start(
        &mut self,
        task_type: TaskType,
        fc: FunctionCode,
        seq: Sequence,
    ) {
        self.app.on_task_start(task_type, fc, seq)
    }

    pub(crate) fn notify_task_success(
        &mut self,
        task_type: TaskType,
        fc: FunctionCode,
        seq: Sequence,
    ) {
        self.app.on_task_success(task_type, fc, seq);
    }

    pub(crate) fn notify_task_fail(&mut self, task_type: TaskType, err: TaskErrorDetail) {
        self.app.on_task_fail(task_type, err.into());
    }

    /// The next request the user queued
    fn next_request(&mut self) -> Option<Task<A, S>> {
        self.request_queue.pop_front()
    }

    /// The task the schedule has due `now`, or when the next one is: the association's automatic
    /// tasks, then its polls, then its link status request
    fn next_scheduled(&self, now: Now) -> Next<Task<A, S>> {
        let now = now.monotonic;
        let (next, time_sync_retry) =
            self.auto_tasks
                .next(now, &self.config, self.events_to_scan());
        // the automatic tasks must complete before polls and link status requests
        let next = match next {
            Next::None => next_poll_or_keep_alive(now, &self.polls, self.next_link_status_deadline),
            next => next,
        };
        // a failed time sync waiting for its retry doesn't hold up the rest of the association
        let next = match time_sync_retry {
            Some(retry) => next.or_not_before(retry),
            None => next,
        };
        match next {
            Next::Now(task) => Next::Now(task.into_task()),
            Next::NotBefore(time) => Next::NotBefore(time),
            Next::None => Next::None,
        }
    }
}

fn next_poll_or_keep_alive(
    now: MonotonicTime,
    polls: &PollMap,
    link_status_deadline: Option<MonotonicTime>,
) -> Next<Scheduled> {
    match polls.next(now) {
        Next::Now(poll) => {
            // always prioritize polls over link status requests
            Next::Now(Scheduled::Poll(poll))
        }
        Next::NotBefore(next_poll) => {
            match next_link_status_task(now, link_status_deadline) {
                Next::None => Next::NotBefore(next_poll),
                Next::Now(x) => Next::Now(x),
                Next::NotBefore(next_link_status) => {
                    // return the earlier one
                    Next::NotBefore(next_poll.min(next_link_status))
                }
            }
        }
        Next::None => {
            // if there are no polls we just defer to the link status
            next_link_status_task(now, link_status_deadline)
        }
    }
}

fn next_link_status_task(now: MonotonicTime, deadline: Option<MonotonicTime>) -> Next<Scheduled> {
    match deadline {
        None => Next::None,
        Some(next) => {
            if now >= next {
                Next::Now(Scheduled::LinkStatus)
            } else {
                Next::NotBefore(next)
            }
        }
    }
}

pub(crate) enum Next<T> {
    None,
    Now(T),
    NotBefore(MonotonicTime),
}

impl<T> Next<T> {
    /// Also wait for `deadline`, if nothing is ready now
    fn or_not_before(self, deadline: MonotonicTime) -> Self {
        match self {
            Self::Now(x) => Self::Now(x),
            Self::NotBefore(next) => Self::NotBefore(next.min(deadline)),
            Self::None => Self::NotBefore(deadline),
        }
    }
}

pub(crate) struct AssociationMap<A: MasterApplication, S: Completions> {
    /// by link address
    map: VecMap<u16, Association<A, S>>,
    /// the addresses of the associations, in the order they get a turn
    priority: Vec<EndpointAddress>,
    /// the time the master was last entered at, which the associations are passed
    now: Now,
    /// the serial of the next poll added to any association
    next_poll_serial: u64,
}

/// Add a poll to `association`, whose first run is one period after `now`, without checking that
/// its request can be formatted: one that can't is disabled the first time it runs.
/// `next_poll_serial` is the master's serial of the next poll added to any association
fn add_poll_at<A: MasterApplication, S: Completions>(
    association: &mut Association<A, S>,
    next_poll_serial: &mut u64,
    request: PollRequest,
    period: Period,
    now: MonotonicTime,
) -> PollId {
    let serial = *next_poll_serial;
    *next_poll_serial = serial.wrapping_add(1);
    association.polls.add(serial, request, period, now);
    PollId::from_raw_parts(association.address.link, serial)
}

/// The associations and polls to build a master with, by
/// [`Master::stream`](crate::master::Master::stream) or [`Master::udp`](crate::master::Master::udp)
pub struct MasterSetup<A: MasterApplication, S: Completions>(AssociationMap<A, S>);

/// An association added to a [`MasterSetup`], to add polls to
pub struct AssociationSetup<'a, A: MasterApplication, S: Completions> {
    association: &'a mut Association<A, S>,
    /// the master's serial of the next poll added to any association
    next_poll_serial: &'a mut u64,
}

impl<A: MasterApplication, S: Completions> MasterSetup<A, S> {
    /// No associations yet
    pub fn new() -> Self {
        Self(AssociationMap::new())
    }

    /// Add an association with the outstation at `address`, returning it to add polls to
    ///
    /// `app` is its application, and its keep-alive timer starts at `now`. `destination` is where
    /// its requests go: the outstation's socket address on an unconnected UDP socket, or
    /// [`PhysAddr::NONE`] on a stream or a connected socket. Fails if there is already an
    /// association with `address`.
    pub fn add_association(
        &mut self,
        address: EndpointAddress,
        destination: PhysAddr,
        config: AssociationConfig,
        app: A,
        now: MonotonicTime,
    ) -> Result<AssociationSetup<'_, A, S>, AssociationError> {
        self.0.register(address, destination, config, app, now)
    }

    pub(crate) fn into_associations(self) -> AssociationMap<A, S> {
        self.0
    }
}

impl<A: MasterApplication, S: Completions> Default for MasterSetup<A, S> {
    fn default() -> Self {
        Self::new()
    }
}

impl<A: MasterApplication, S: Completions> core::fmt::Debug for MasterSetup<A, S> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("MasterSetup").finish_non_exhaustive()
    }
}

impl<A: MasterApplication, S: Completions> AssociationSetup<'_, A, S> {
    /// Add a poll that reads `request`, waiting `period` before each run, the first counted from
    /// `now`, and return its id. A poll whose request can't be formatted is disabled the first
    /// time it runs.
    pub fn add_poll(&mut self, request: ReadRequest, period: Period, now: MonotonicTime) -> PollId {
        add_poll_at(
            self.association,
            self.next_poll_serial,
            PollRequest::from(request),
            period,
            now,
        )
    }
}

impl<A: MasterApplication, S: Completions> core::fmt::Debug for AssociationSetup<'_, A, S> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("AssociationSetup").finish_non_exhaustive()
    }
}

/// What a task that ended leaves to schedule. It counts from when the master looks for the next
/// task: the application's callbacks have run by then, and the task's last confirm was written
pub(crate) enum Reschedule {
    /// the next run of a periodic poll, one period later
    Poll(PollRun),
    /// the retry of the startup integrity scan, after its backoff
    Integrity,
    /// the retry of the automatic event scan, after its backoff
    Events,
    /// the retry of the automatic time sync, after its backoff
    TimeSync,
    /// the retry of another automatic task, after its backoff
    Auto(AutoTask),
}

#[derive(Copy, Clone)]
pub(crate) struct NoAssociation {
    pub(crate) address: EndpointAddress,
}

impl<A: MasterApplication, S: Completions> AssociationMap<A, S> {
    pub(crate) fn new() -> Self {
        Self {
            map: VecMap::default(),
            priority: Vec::new(),
            now: Now::new(MonotonicTime::from_elapsed(Duration::ZERO), None),
            next_poll_serial: 0,
        }
    }

    /// End the session: fail the queued requests with `err`, and start each association over for
    /// the next session. The timers keep running from one session to the next
    pub(crate) fn end_session(&mut self, err: TaskErrorDetail) {
        self.schedule_ended();
        for association in self.map.values_mut() {
            association.reset(err);
        }
    }

    /// Whether the master has an association with `address`
    pub(crate) fn contains(&self, address: EndpointAddress) -> bool {
        self.map.contains(address.raw_value())
    }

    /// Enter the master at `now`
    pub(crate) fn enter(&mut self, now: Now) {
        self.now = now;
    }

    /// Schedule what the last task left when it ended, counted from the time the master has
    pub(super) fn schedule_ended(&mut self) {
        for association in self.map.values_mut() {
            association.schedule_ended(self.now);
        }
    }

    /// The time the master was last entered at
    pub(crate) fn now(&self) -> Now {
        self.now
    }

    /// Add an association reached at `destination` whose timers start `now`, unless one has its
    /// address, returning it to add polls to
    pub(crate) fn register(
        &mut self,
        address: EndpointAddress,
        destination: PhysAddr,
        config: AssociationConfig,
        app: A,
        now: MonotonicTime,
    ) -> Result<AssociationSetup<'_, A, S>, AssociationError> {
        let to = FragmentAddr {
            link: address,
            phys: destination,
        };
        let association = self
            .map
            .insert_with(address.raw_value(), || {
                Association::new(to, config, app, now)
            })
            .ok_or(AssociationErrorDetail::DuplicateAddress(address))?;
        self.priority.push(address);
        Ok(AssociationSetup {
            association,
            next_poll_serial: &mut self.next_poll_serial,
        })
    }

    /// Add a poll to the association with `address`, whose timer starts `now`
    pub(crate) fn add_poll(
        &mut self,
        address: EndpointAddress,
        request: PollRequest,
        period: Period,
        now: MonotonicTime,
    ) -> Result<PollId, NoAssociation> {
        let association = self
            .map
            .get_mut(address.raw_value())
            .ok_or(NoAssociation { address })?;
        Ok(add_poll_at(
            association,
            &mut self.next_poll_serial,
            request,
            period,
            now,
        ))
    }

    /// Make the poll with `id` due
    pub(crate) fn demand_poll(&mut self, id: PollId) -> Result<(), PollErrorDetail> {
        let found = self
            .map
            .get_mut(id.address().raw_value())
            .is_some_and(|x| x.polls.demand(id.serial()));
        if !found {
            return Err(PollErrorDetail::NoSuchPoll(id));
        }
        Ok(())
    }

    pub(crate) fn remove_poll(&mut self, id: PollId) -> Result<(), PollErrorDetail> {
        let found = self
            .map
            .get_mut(id.address().raw_value())
            .is_some_and(|x| x.polls.remove(id.serial()));
        if !found {
            return Err(PollErrorDetail::NoSuchPoll(id));
        }
        Ok(())
    }

    /// Remove the association with `address`, failing its queued requests, and return its
    /// application
    pub(crate) fn remove(&mut self, address: EndpointAddress) -> Option<A> {
        self.priority.retain(|x| *x != address);
        let mut association = self.map.remove(address.raw_value())?;
        association.fail_queued_requests(TaskErrorDetail::NoSuchAssociation(address));
        Some(association.app)
    }

    /// Queue a user request on the association with `address`, or refuse it if the master has no
    /// such association or the association's queue is full, checked in that order. A refused
    /// request is completed with the matching error before this returns
    pub(crate) fn enqueue(
        &mut self,
        address: EndpointAddress,
        task: Task<A, S>,
    ) -> Result<(), TaskError> {
        let (task, err) = match self.map.get_mut(address.raw_value()) {
            None => (task, TaskErrorDetail::NoSuchAssociation(address)),
            Some(association) => match association.request_queue.try_push(task) {
                Ok(()) => return Ok(()),
                Err(Full(task)) => (task, TaskErrorDetail::TooManyRequests),
            },
        };
        task.on_task_error(err);
        Err(err.into())
    }

    /// The association with `address`
    pub(crate) fn get_mut(
        &mut self,
        address: EndpointAddress,
    ) -> Result<&mut Association<A, S>, NoAssociation> {
        match self.map.get_mut(address.raw_value()) {
            Some(x) => Ok(x),
            None => Err(NoAssociation { address }),
        }
    }

    /// Select the next task at the time the master was entered
    pub(crate) fn next_task(&mut self) -> Next<AssociationTask<A, S>> {
        self.schedule_ended();
        match self.next_request() {
            Some(task) => Next::Now(task),
            None => self.next_scheduled(),
        }
    }

    /// The oldest request of the first association in line with one, which moves to the back of
    /// the line, as in the schedule's pass
    fn next_request(&mut self) -> Option<AssociationTask<A, S>> {
        // `enumerate` panics past `usize::MAX` items, which the no-panic check can't rule out
        for (index, address) in (0..self.priority.len()).zip(&self.priority) {
            let Some(association) = self.map.get_mut(address.raw_value()) else {
                continue;
            };
            if let Some(task) = association.next_request() {
                move_to_back(&mut self.priority, index);
                return Some(AssociationTask::new(association.dest(), task));
            }
        }
        None
    }

    /// The task the schedule of the first association in line has due, or when the earliest one is
    fn next_scheduled(&mut self) -> Next<AssociationTask<A, S>> {
        let mut next = Next::None;
        // `enumerate` panics past `usize::MAX` items, which the no-panic check can't rule out
        for (index, address) in (0..self.priority.len()).zip(&self.priority) {
            let Some(association) = self.map.get_mut(address.raw_value()) else {
                continue;
            };
            match association.next_scheduled(self.now) {
                Next::Now(task) => {
                    // to the back of the line, even if its time sync fails to start: the next
                    // scan then starts after it, so associations whose time syncs keep failing
                    // can't hold up the others
                    move_to_back(&mut self.priority, index);
                    return Next::Now(AssociationTask::new(association.dest(), task));
                }
                Next::NotBefore(time) => next = next.or_not_before(time),
                Next::None => {}
            }
        }
        next
    }
}

/// Move the association at `index` in line to the back of the line
///
/// It swaps it along, rather than removing it and adding it back, so it never allocates.
fn move_to_back(line: &mut [EndpointAddress], index: usize) {
    let mut places = line.iter_mut().skip(index);
    let Some(mut place) = places.next() else {
        return;
    };
    for next in places {
        core::mem::swap(place, next);
        place = next;
    }
}

#[cfg(test)]
mod retry_tests {
    use super::*;
    use core::time::Duration;

    #[test]
    fn retry_delays_too_long_to_represent_saturate() {
        let config = AssociationConfig {
            auto_tasks_retry_strategy: RetryStrategy::new(
                Period::saturating(Duration::MAX),
                Period::saturating(Duration::MAX),
            ),
            ..AssociationConfig::default()
        };

        let now = MonotonicTime::from_elapsed(Duration::from_secs(100));
        let mut state = AutoTaskState::Pending;
        // the first failure, then a retry whose delay would double past the maximum
        for _ in 0..2 {
            state.failure(config.auto_tasks_retry_strategy, now);
            assert!(matches!(
                state.create_next_task(now, unreachable_task),
                // Tokio's timer clamps the sleep; the schedule only saturates
                Next::NotBefore(x) if x == MonotonicTime::from_elapsed(Duration::MAX)
            ));
        }
    }

    fn unreachable_task() -> Scheduled {
        panic!("the task isn't due")
    }
}
