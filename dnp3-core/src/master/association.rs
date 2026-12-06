// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::master::AssociationError;
use crate::master::ReadRequest;
use crate::phys::PhysAddr;
use alloc::collections::btree_map::Entry;
use alloc::collections::{BTreeMap, VecDeque};
use core::net::SocketAddr;
use core::num::NonZeroUsize;
use core::time::Duration;

use xxhash_rust::xxh64::xxh64;

use crate::app::parse::parser::Response;
use crate::app::EventClasses;
use crate::app::Timestamp;
use crate::app::{ExponentialBackOff, FunctionCode, RetryStrategy};
use crate::app::{Iin, ResponseHeader};
use crate::app::{Period, Sequence, Timeout};
use crate::link::EndpointAddress;
use crate::master::completion::Completions;
use crate::master::error::{
    AssociationErrorDetail, PollErrorDetail, TaskError, TaskErrorDetail, TimeSyncErrorDetail,
};
use crate::master::extract::{extract_measurements, Delivered, ProcessableResponse};
use crate::master::poll::{ActivePoll, PollId, PollMap, PollRun};
use crate::master::request::{Classes, PollRequest, TimeSyncProcedure};
use crate::master::tasks::auto::AutoTask;
use crate::master::tasks::time::{FailedStart, PendingTimeSync, TimeSyncSink};
use crate::master::tasks::{AssociationTask, QueuedTask, ReadTask, Task};
use crate::master::{MasterApplication, ReadType, TaskType};
use crate::transport::FragmentAddr;
use crate::util::clock::{MonotonicTime, Now};

/// Configuration for a master association
///
/// Start from [`AssociationConfig::default`] and change it with the setters.
#[derive(Debug, Copy, Clone)]
pub struct AssociationConfig {
    pub(crate) response_timeout: Timeout,
    pub(crate) disable_unsol_classes: EventClasses,
    pub(crate) enable_unsol_classes: EventClasses,
    pub(crate) startup_integrity_classes: Classes,
    pub(crate) auto_time_sync: Option<TimeSyncProcedure>,
    pub(crate) auto_tasks_retry_strategy: RetryStrategy,
    pub(crate) keep_alive: Option<Period>,
    pub(crate) auto_integrity_scan_on_buffer_overflow: bool,
    pub(crate) event_scan_on_events_available: EventClasses,
    pub(crate) max_queued_user_requests: NonZeroUsize,
}

impl AssociationConfig {
    const fn default_max_queued_user_requests() -> NonZeroUsize {
        match NonZeroUsize::new(16) {
            Some(value) => value,
            None => NonZeroUsize::MIN,
        }
    }

    const fn default_keep_alive() -> Option<Period> {
        Some(Period::saturating(Duration::from_secs(60)))
    }

    /// A configuration with no startup integrity poll, no unsolicited setup and no automatic
    /// scans, so tests see only the requests they make
    #[cfg(test)]
    pub(crate) fn quiet() -> Self {
        Self {
            response_timeout: Timeout::default(),
            disable_unsol_classes: EventClasses::none(),
            enable_unsol_classes: EventClasses::none(),
            startup_integrity_classes: Classes::none(),
            auto_time_sync: None,
            auto_tasks_retry_strategy: RetryStrategy::default(),
            keep_alive: None,
            auto_integrity_scan_on_buffer_overflow: false,
            event_scan_on_events_available: EventClasses::none(),
            max_queued_user_requests: Self::default_max_queued_user_requests(),
        }
    }

    /// Timeout for responses on this association (default: [`Timeout::default`])
    #[must_use]
    pub fn response_timeout(self, value: Timeout) -> Self {
        Self {
            response_timeout: value,
            ..self
        }
    }

    /// Event classes to disable on startup (default: all)
    #[must_use]
    pub fn disable_unsol_classes(self, value: EventClasses) -> Self {
        Self {
            disable_unsol_classes: value,
            ..self
        }
    }

    /// Event classes to enable on startup (default: all)
    #[must_use]
    pub fn enable_unsol_classes(self, value: EventClasses) -> Self {
        Self {
            enable_unsol_classes: value,
            ..self
        }
    }

    /// Integrity classes to ask for on startup and when an outstation restart is detected
    /// (default: all)
    ///
    /// For conformance, this should be Class 1230.
    #[must_use]
    pub fn startup_integrity_classes(self, value: Classes) -> Self {
        Self {
            startup_integrity_classes: value,
            ..self
        }
    }

    /// Automatic time synchronization based on the NEED_TIME IIN bit; `None` disables it
    /// (default: `None`)
    #[must_use]
    pub fn auto_time_sync(self, value: Option<TimeSyncProcedure>) -> Self {
        Self {
            auto_time_sync: value,
            ..self
        }
    }

    /// Retry strategy for automatic tasks (default: [`RetryStrategy::default`])
    #[must_use]
    pub fn auto_tasks_retry_strategy(self, value: RetryStrategy) -> Self {
        Self {
            auto_tasks_retry_strategy: value,
            ..self
        }
    }

    /// Keep-alive period (default: 60 seconds)
    ///
    /// When no bytes are received for this period, a `REQUEST_LINK_STATUS` request is sent.
    /// `None` disables keep-alives.
    #[must_use]
    pub fn keep_alive(self, value: Option<Period>) -> Self {
        Self {
            keep_alive: value,
            ..self
        }
    }

    /// Perform an integrity scan when `EVENT_BUFFER_OVERFLOW` is detected (default: `true`)
    #[must_use]
    pub fn auto_integrity_scan_on_buffer_overflow(self, value: bool) -> Self {
        Self {
            auto_integrity_scan_on_buffer_overflow: value,
            ..self
        }
    }

    /// Classes to scan automatically when their IIN bit is detected (default: none)
    #[must_use]
    pub fn event_scan_on_events_available(self, value: EventClasses) -> Self {
        Self {
            event_scan_on_events_available: value,
            ..self
        }
    }

    /// Maximum number of user requests (commands, ad hoc reads, ...) queued before
    /// back-pressure fails additional requests with a [`crate::master::TaskError`] (default: 16)
    #[must_use]
    pub fn max_queued_user_requests(self, value: NonZeroUsize) -> Self {
        Self {
            max_queued_user_requests: value,
            ..self
        }
    }
}

impl Default for AssociationConfig {
    fn default() -> Self {
        Self {
            response_timeout: Timeout::default(),
            disable_unsol_classes: EventClasses::all(),
            enable_unsol_classes: EventClasses::all(),
            startup_integrity_classes: Classes::all(),
            auto_time_sync: None,
            auto_tasks_retry_strategy: RetryStrategy::default(),
            keep_alive: Self::default_keep_alive(),
            auto_integrity_scan_on_buffer_overflow: true,
            event_scan_on_events_available: EventClasses::none(),
            max_queued_user_requests: Self::default_max_queued_user_requests(),
        }
    }
}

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

    /// True if the task failed and is waiting to retry
    fn has_failed(&self) -> bool {
        matches!(self, Self::Failed(..))
    }

    /// Create a `Next<Scheduled>`, given the time it is `now`
    fn create_next_task(
        &self,
        now: MonotonicTime,
        builder: impl FnOnce() -> Scheduled,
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
        if self.clear_restart_iin.is_active() {
            return (
                self.clear_restart_iin
                    .create_next_task(now, || Scheduled::Auto(AutoTask::ClearRestartBit)),
                None,
            );
        }

        if config.disable_unsol_classes.any() && self.disable_unsolicited.is_active() {
            return (
                self.disable_unsolicited.create_next_task(now, || {
                    Scheduled::Auto(AutoTask::DisableUnsolicited(config.disable_unsol_classes))
                }),
                None,
            );
        }

        // the time sync goes before the integrity scan (IEEE 1815-2012 5.1.1.1.2 and 5.1.1.2),
        // unless it failed: then it retries after the scan once its backoff ends, and doesn't
        // hold up anything while it waits
        if !self.time_sync.has_failed() {
            if let Some(task) = self.time_sync_if_due(now, config) {
                return (Next::Now(task), None);
            }
        }

        if config.startup_integrity_classes.any() && self.integrity_scan.is_active() {
            return (
                self.integrity_scan.create_next_task(now, || {
                    Scheduled::StartupIntegrity(config.startup_integrity_classes)
                }),
                None,
            );
        }

        if let Some(task) = self.time_sync_if_due(now, config) {
            return (Next::Now(task), None);
        }
        let retry = self.time_sync_retry(now, config);

        if config.enable_unsol_classes.any() && self.enabled_unsolicited.is_active() {
            return (
                self.enabled_unsolicited.create_next_task(now, || {
                    Scheduled::Auto(AutoTask::EnableUnsolicited(config.enable_unsol_classes))
                }),
                retry,
            );
        }

        if events_to_scan.any() {
            return (
                self.event_scan
                    .create_next_task(now, || Scheduled::EventScan(events_to_scan)),
                retry,
            );
        }

        (Next::None, retry)
    }

    /// The automatic time sync, if it's enabled and due now
    fn time_sync_if_due(
        &self,
        now: MonotonicTime,
        config: &AssociationConfig,
    ) -> Option<Scheduled> {
        let procedure = config.auto_time_sync?;
        match self
            .time_sync
            .create_next_task(now, || Scheduled::TimeSync(procedure))
        {
            Next::Now(task) => Some(task),
            Next::NotBefore(_) | Next::None => None,
        }
    }

    /// When the automatic time sync retries, if it failed and is waiting for its backoff to end
    fn time_sync_retry(
        &self,
        now: MonotonicTime,
        config: &AssociationConfig,
    ) -> Option<MonotonicTime> {
        config.auto_time_sync?;
        match self.time_sync {
            AutoTaskState::Failed(_, next) if now < next => Some(next),
            AutoTaskState::Idle | AutoTaskState::Pending | AutoTaskState::Failed(..) => None,
        }
    }
}

#[derive(Debug, Copy, Clone, PartialEq)]
struct LastUnsolFragment {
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
    fn into_task<A: MasterApplication, S: Completions>(self) -> QueuedTask<A, S> {
        match self {
            Self::Auto(task) => task.wrap().into(),
            Self::StartupIntegrity(classes) => ReadTask::StartupIntegrity(classes).wrap().into(),
            Self::EventScan(classes) => ReadTask::EventScan(classes).wrap().into(),
            Self::TimeSync(procedure) => PendingTimeSync::auto(procedure).into(),
            Self::Poll(poll) => ReadTask::PeriodicPoll(poll).wrap().into(),
            // a keep-alive, which no one waits for
            Self::LinkStatus => Task::LinkStatus(None).into(),
        }
    }
}

/// A logical connection between a master and an outstation
/// as defined by the DNP3 standard. A master manages requests
/// and responses for multiple associations (i.e. multi-drop).
pub(crate) struct Association<A: MasterApplication, S: Completions> {
    address: FragmentAddr,
    /// the registration that tells it apart from an association added at its address later
    registration: u32,
    seq: Sequence,
    last_unsol_frag: Option<LastUnsolFragment>,
    request_queue: VecDeque<QueuedTask<A, S>>,
    auto_tasks: TaskStates,
    app: A,
    config: AssociationConfig,
    polls: PollMap,
    next_link_status_deadline: Option<MonotonicTime>,
    startup_integrity_done: bool,
    events_available: EventClasses,
}

impl<A: MasterApplication, S: Completions> Association<A, S> {
    /// An association whose timers start when [`Self::start`] is called
    pub(crate) fn new(address: FragmentAddr, config: AssociationConfig, app: A) -> Self {
        Self {
            address,
            registration: 0,
            seq: Sequence::default(),
            last_unsol_frag: None,
            request_queue: VecDeque::new(),
            auto_tasks: TaskStates::new(),
            app,
            config,
            polls: PollMap::new(),
            next_link_status_deadline: None,
            startup_integrity_done: false,
            events_available: EventClasses::none(),
        }
    }

    /// Start the keep-alive timer, and those of the polls added before, at `now`
    pub(crate) fn start(&mut self, now: MonotonicTime) {
        self.next_link_status_deadline = self.config.keep_alive.map(|period| period.deadline(now));
        self.polls.start(now);
    }

    /// The association's destination and registration, which find it again only while it's the
    /// association registered then
    pub(crate) fn registered(&self) -> RegisteredDest {
        RegisteredDest {
            dest: self.address,
            registration: self.registration,
        }
    }

    /// Whether the queue of user requests is full
    fn is_full(&self) -> bool {
        self.request_queue.len() >= self.config.max_queued_user_requests.get()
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

    pub(crate) fn complete_poll(&mut self, now: Now, run: PollRun) {
        self.polls.complete(run, now.monotonic)
    }

    /// Disable the periodic poll of `run`, whose request can't be formatted, so it can't be run
    pub(crate) fn disable_poll(&mut self, run: PollRun) {
        tracing::error!(
            "disabling poll {} of association {}: its request can't be formatted",
            run.serial,
            self.address.link
        );
        self.polls.disable(run);
    }

    /// How long to wait for a response to a request
    pub(crate) fn response_timeout(&self) -> Timeout {
        self.config.response_timeout
    }

    pub(crate) fn seq(&self) -> Sequence {
        self.seq
    }
    pub(crate) fn increment_seq(&mut self) -> Sequence {
        self.seq.increment()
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
            tracing::info!("scheduled auto event scan");
        }
    }

    pub(crate) fn on_restart_iin_observed(&mut self) {
        if self.auto_tasks.clear_restart_iin.is_idle() {
            tracing::warn!("device restart detected (address == {})", self.address.link);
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
            tracing::info!("event buffer overflow detected, queuing integrity scan");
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

    pub(crate) fn on_integrity_scan_failure(&mut self, now: Now) {
        self.auto_tasks
            .integrity_scan
            .failure(self.config.auto_tasks_retry_strategy, now.monotonic);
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

    pub(crate) fn on_event_scan_failure(&mut self, now: Now) {
        self.auto_tasks
            .event_scan
            .failure(self.config.auto_tasks_retry_strategy, now.monotonic);
    }

    pub(crate) fn on_auto_task_success(&mut self, task: &AutoTask) {
        self.auto_tasks.on_success(task);
    }

    pub(crate) fn on_auto_task_failure(&mut self, now: Now, task: &AutoTask) {
        self.auto_tasks
            .state_mut(task)
            .failure(self.config.auto_tasks_retry_strategy, now.monotonic);
    }

    pub(crate) fn on_time_sync_success(&mut self) {
        self.auto_tasks.time_sync.done();
    }

    pub(crate) fn on_time_sync_failure(&mut self, now: Now, err: TimeSyncErrorDetail) {
        tracing::warn!("auto time sync failed: {err}");
        self.auto_tasks
            .time_sync
            .failure(self.config.auto_tasks_retry_strategy, now.monotonic);
    }

    pub(crate) fn on_link_activity(&mut self, now: Now) {
        self.next_link_status_deadline = self
            .config
            .keep_alive
            .map(|period| period.deadline(now.monotonic))
    }

    pub(crate) async fn handle_unsolicited_response(&mut self, response: &Response<'_>) -> bool {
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
        if self.is_integrity_complete() || response.raw_objects.is_empty() {
            let new_frag = LastUnsolFragment::new(response);

            // Ignore repeat
            if self.last_unsol_frag == Some(new_frag) {
                tracing::warn!("ignoring duplicate unsolicited response");
                self.app
                    .on_unsolicited_response(true, new_frag.header.control.seq);
                return true; // still want to send confirmation if requested
            }

            // An invalid response isn't confirmed or remembered, so the outstation's retry isn't
            // taken for a duplicate
            let objects = match ProcessableResponse::new(response.objects) {
                Ok(objects) => objects,
                Err(err) => {
                    tracing::warn!("discarding unsolicited response: {err}");
                    return false;
                }
            };

            extract_measurements(
                ReadType::Unsolicited,
                response.header,
                objects,
                &mut self.app,
            )
            .await;

            // remembered only once delivered, so if delivery stops part way, the outstation's retry
            // is delivered again rather than taken for a duplicate
            self.last_unsol_frag = Some(new_frag);

            self.app
                .on_unsolicited_response(false, new_frag.header.control.seq);

            true
        } else {
            tracing::warn!(
                "ignoring unsolicited response received before the end of the startup procedure"
            );
            false
        }
    }

    pub(crate) async fn handle_read_response(
        &mut self,
        read_type: ReadType,
        header: ResponseHeader,
        objects: ProcessableResponse<'_>,
    ) -> Delivered {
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
    fn next_request(&mut self) -> Option<QueuedTask<A, S>> {
        self.request_queue.pop_front()
    }

    /// The task the schedule has due `now`, or when the next one is
    fn next_scheduled(&mut self, now: Now) -> Next<QueuedTask<A, S>> {
        match next_scheduled(
            now.monotonic,
            &self.auto_tasks,
            &self.config,
            self.events_to_scan(),
            &self.polls,
            self.next_link_status_deadline,
        ) {
            Next::Now(task) => Next::Now(task.into_task()),
            Next::NotBefore(time) => Next::NotBefore(time),
            Next::None => Next::None,
        }
    }
}

/// The task an association runs next, given its schedule: its automatic tasks, then its polls,
/// then its link status request
fn next_scheduled(
    now: MonotonicTime,
    auto_tasks: &TaskStates,
    config: &AssociationConfig,
    events_to_scan: EventClasses,
    polls: &PollMap,
    link_status_deadline: Option<MonotonicTime>,
) -> Next<Scheduled> {
    let (next, time_sync_retry) = auto_tasks.next(now, config, events_to_scan);
    // the automatic tasks must complete before polls and link status requests
    let next = match next {
        Next::None => next_poll_or_keep_alive(now, polls, link_status_deadline),
        next => next,
    };
    // a failed time sync waiting for its retry doesn't hold up the rest of the association
    match time_sync_retry {
        Some(retry) => next.or_not_before(retry),
        None => next,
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

/// An association as it was registered: its destination, link and physical address, and the
/// registration that tells it apart from an association added at the same link address after it
/// was removed. All of the master's work for an association carries it, and finds the
/// association again through it alone
#[derive(Copy, Clone, Debug)]
pub(crate) struct RegisteredDest {
    dest: FragmentAddr,
    registration: u32,
}

impl RegisteredDest {
    /// The association registered as `registration`, whose requests go to `dest`
    pub(crate) fn new(dest: FragmentAddr, registration: u32) -> Self {
        Self { dest, registration }
    }

    /// The number the association was registered with
    pub(crate) fn registration(self) -> u32 {
        self.registration
    }

    /// Where the association's requests go
    pub(crate) fn dest(self) -> FragmentAddr {
        self.dest
    }

    /// The association's link address
    pub(crate) fn link(self) -> EndpointAddress {
        self.dest.link
    }
}

pub(crate) struct AssociationMap<A: MasterApplication, S: Completions> {
    map: BTreeMap<EndpointAddress, Association<A, S>>,
    priority: VecDeque<EndpointAddress>,
    /// the time the master was last entered at, which the associations are passed
    now: Now,
    /// what the last task left to do at the next entry's time
    deferred: Option<Deferred<TimeSyncSink<S>>>,
    /// whether the master is communicating: user requests are queued only then
    online: bool,
    /// the serial of the next poll added to any association
    next_poll_serial: u64,
    /// the registration of the next association added, which wraps after 2^32: a response tells
    /// a removed association from one added at its address unless exactly that many were added
    /// while it was outstanding
    next_registration: u32,
}

/// Add a poll to `association` at `now`, whose timer starts then, or when the association starts
/// if `None`, without checking that its request can be formatted: one that can't is disabled the
/// first time it runs. `next_poll_serial` is the master's serial of the next poll added to any
/// association
fn add_poll_at<A: MasterApplication, S: Completions>(
    association: &mut Association<A, S>,
    next_poll_serial: &mut u64,
    request: PollRequest,
    period: Period,
    now: Option<MonotonicTime>,
) -> PollId {
    let serial = *next_poll_serial;
    *next_poll_serial = serial.wrapping_add(1);
    association.polls.add(serial, request, period, now);
    PollId::from_raw_parts(association.address.link, serial)
}

/// The associations of a master and their polls, added before it's built
struct Setup<A: MasterApplication, S: Completions> {
    associations: AssociationMap<A, S>,
}

impl<A: MasterApplication, S: Completions> Setup<A, S> {
    fn new() -> Self {
        Self {
            associations: AssociationMap::new(),
        }
    }

    fn add_association(
        &mut self,
        address: FragmentAddr,
        config: AssociationConfig,
        app: A,
    ) -> Result<AssociationSetup<'_, A, S>, AssociationError> {
        let (association, next_poll_serial) = self
            .associations
            .insert(Association::new(address, config, app))?;
        Ok(AssociationSetup {
            association,
            next_poll_serial,
        })
    }

    /// The associations, for a master built at `now`, which starts their timers
    fn into_associations(self, now: MonotonicTime) -> AssociationMap<A, S> {
        let mut associations = self.associations;
        associations.now = Now::new(now, None);
        for association in associations.map.values_mut() {
            association.start(now);
        }
        associations
    }
}

/// The associations and polls of a master on a stream, such as TCP, TLS or a serial port, which
/// has one peer, added before [`Master::stream`](crate::master::Master::stream) builds it
///
/// Their timers start when the master is built.
pub struct StreamMasterSetup<A: MasterApplication, S: Completions>(Setup<A, S>);

/// The associations and polls of a master on a UDP socket, each reached at its outstation's
/// socket address, added before [`Master::udp`](crate::master::Master::udp) builds it
///
/// Their timers start when the master is built.
pub struct UdpMasterSetup<A: MasterApplication, S: Completions>(Setup<A, S>);

/// An association added to a [`StreamMasterSetup`] or a [`UdpMasterSetup`], to add polls to
pub struct AssociationSetup<'a, A: MasterApplication, S: Completions> {
    association: &'a mut Association<A, S>,
    /// the master's serial of the next poll added to any association
    next_poll_serial: &'a mut u64,
}

impl<A: MasterApplication, S: Completions> StreamMasterSetup<A, S> {
    /// No associations yet
    pub fn new() -> Self {
        Self(Setup::new())
    }

    /// Add an association with the outstation at `address`, whose application is `app`. Fails if
    /// the setup already has an association with `address`.
    pub fn add_association(
        &mut self,
        address: EndpointAddress,
        config: AssociationConfig,
        app: A,
    ) -> Result<AssociationSetup<'_, A, S>, AssociationError> {
        let address = FragmentAddr {
            link: address,
            phys: PhysAddr::NONE,
        };
        self.0.add_association(address, config, app)
    }

    /// The associations, for a master built at `now`
    pub(crate) fn into_associations(self, now: MonotonicTime) -> AssociationMap<A, S> {
        self.0.into_associations(now)
    }
}

impl<A: MasterApplication, S: Completions> UdpMasterSetup<A, S> {
    /// No associations yet
    pub fn new() -> Self {
        Self(Setup::new())
    }

    /// Add an association with the outstation at `address`, reached at `destination`, whose
    /// application is `app`. Fails if the setup already has an association with `address`.
    pub fn add_association(
        &mut self,
        address: EndpointAddress,
        destination: SocketAddr,
        config: AssociationConfig,
        app: A,
    ) -> Result<AssociationSetup<'_, A, S>, AssociationError> {
        let address = FragmentAddr {
            link: address,
            phys: PhysAddr::from(destination),
        };
        self.0.add_association(address, config, app)
    }

    /// The associations, for a master built at `now`
    pub(crate) fn into_associations(self, now: MonotonicTime) -> AssociationMap<A, S> {
        self.0.into_associations(now)
    }
}

impl<A: MasterApplication, S: Completions> Default for StreamMasterSetup<A, S> {
    fn default() -> Self {
        Self::new()
    }
}

impl<A: MasterApplication, S: Completions> Default for UdpMasterSetup<A, S> {
    fn default() -> Self {
        Self::new()
    }
}

impl<A: MasterApplication, S: Completions> core::fmt::Debug for StreamMasterSetup<A, S> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("StreamMasterSetup").finish_non_exhaustive()
    }
}

impl<A: MasterApplication, S: Completions> core::fmt::Debug for UdpMasterSetup<A, S> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("UdpMasterSetup").finish_non_exhaustive()
    }
}

impl<A: MasterApplication, S: Completions> AssociationSetup<'_, A, S> {
    /// Add a poll that reads `request` every `period`, returning its id. Its timer starts when the
    /// master is built. A poll whose request can't be formatted is disabled the first time it runs.
    pub fn add_poll(&mut self, request: ReadRequest, period: Period) -> PollId {
        add_poll_at(
            self.association,
            self.next_poll_serial,
            PollRequest::from(request),
            period,
            None,
        )
    }
}

impl<A: MasterApplication, S: Completions> core::fmt::Debug for AssociationSetup<'_, A, S> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("AssociationSetup").finish_non_exhaustive()
    }
}

/// What a task leaves for the master's next entry to do at that entry's time, because the
/// application's callbacks ran since the time the master has: the next run of a periodic poll
/// counts from after its read's callbacks, and the retry of an automatic time sync from after
/// the callbacks that reported its failure
enum Deferred<D> {
    PollRun(RegisteredDest, PollRun),
    /// a time sync that failed to start: its requester is told at the next entry
    TimeSyncStart(RegisteredDest, FailedStart<D>),
    /// an automatic time sync that failed on a response
    TimeSyncFailure(RegisteredDest, TimeSyncErrorDetail),
}

/// A time sync failed to start, and the application's callbacks were told: scan the schedule
/// again
pub(crate) struct StartFailed;

#[derive(Copy, Clone)]
pub(crate) struct NoAssociation {
    pub(crate) address: EndpointAddress,
}

impl<A: MasterApplication, S: Completions> AssociationMap<A, S> {
    pub(crate) fn new() -> Self {
        Self {
            map: BTreeMap::new(),
            priority: VecDeque::new(),
            now: Now::new(MonotonicTime::from_elapsed(Duration::ZERO), None),
            deferred: None,
            online: false,
            next_poll_serial: 0,
            next_registration: 0,
        }
    }

    /// Start communicating. The timers keep running from one session to the next
    pub(crate) fn begin_session(&mut self) {
        self.online = true;
    }

    /// End the session: fail the queued requests with `err`, and start each association over for
    /// the next session
    pub(crate) fn end_session(&mut self, err: TaskErrorDetail) {
        self.reset(err);
        self.online = false;
    }

    /// Stop communicating without ending the session, leaving the queued requests and the
    /// associations as they are for the next session to end
    pub(crate) fn disconnect(&mut self) {
        self.online = false;
    }

    pub(crate) fn is_online(&self) -> bool {
        self.online
    }

    /// Enter the master at `now`, doing first what the last task left for this time
    pub(crate) fn enter(&mut self, now: Now) {
        self.now = now;
        match self.deferred.take() {
            Some(Deferred::PollRun(id, run)) => {
                if let Ok(association) = self.get_registered(id) {
                    association.complete_poll(now, run);
                }
            }
            Some(Deferred::TimeSyncStart(id, failed)) => match self.get_registered(id) {
                Ok(association) => association.fail_time_sync_start(now, failed),
                Err(_) => failed.fail_removed(),
            },
            Some(Deferred::TimeSyncFailure(id, err)) => {
                if let Ok(association) = self.get_registered(id) {
                    association.on_time_sync_failure(now, err);
                }
            }
            None => {}
        }
    }

    /// The time the master was last entered at
    pub(crate) fn now(&self) -> Now {
        self.now
    }

    /// Schedule the next run of a periodic poll whose run completed, at the next entry
    pub(crate) fn complete_poll_later(&mut self, id: RegisteredDest, run: PollRun) {
        self.deferred = Some(Deferred::PollRun(id, run));
    }

    /// Retry an automatic time sync that failed on a response, after a delay from the next entry
    pub(crate) fn fail_time_sync_later(&mut self, id: RegisteredDest, err: TimeSyncErrorDetail) {
        self.deferred = Some(Deferred::TimeSyncFailure(id, err));
    }

    fn reset(&mut self, err: TaskErrorDetail) {
        for association in &mut self.map.values_mut() {
            association.reset(err);
        }
    }

    /// Add an association whose timers start `now`
    pub(crate) fn register(
        &mut self,
        address: FragmentAddr,
        config: AssociationConfig,
        app: A,
        now: MonotonicTime,
    ) -> Result<(), AssociationErrorDetail> {
        self.insert(Association::new(address, config, app))?
            .0
            .start(now);
        Ok(())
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
            .get_mut(&address)
            .ok_or(NoAssociation { address })?;
        Ok(add_poll_at(
            association,
            &mut self.next_poll_serial,
            request,
            period,
            Some(now),
        ))
    }

    /// Run the poll with `id` at `now`
    pub(crate) fn demand_poll(
        &mut self,
        id: PollId,
        now: MonotonicTime,
    ) -> Result<(), PollErrorDetail> {
        let found = self
            .map
            .get_mut(&id.address())
            .is_some_and(|x| x.polls.demand(id.serial(), now));
        if !found {
            return Err(PollErrorDetail::NoSuchPoll(id));
        }
        Ok(())
    }

    pub(crate) fn remove_poll(&mut self, id: PollId) -> Result<(), PollErrorDetail> {
        let found = self
            .map
            .get_mut(&id.address())
            .is_some_and(|x| x.polls.remove(id.serial()));
        if !found {
            return Err(PollErrorDetail::NoSuchPoll(id));
        }
        Ok(())
    }

    /// Insert an association with the next registration, unless one has its address, returning
    /// it with the serial of the next poll added to any association, so polls can be added to it
    /// without looking it up
    fn insert(
        &mut self,
        mut association: Association<A, S>,
    ) -> Result<(&mut Association<A, S>, &mut u64), AssociationErrorDetail> {
        let address = association.address.link;
        match self.map.entry(address) {
            Entry::Occupied(_) => Err(AssociationErrorDetail::DuplicateAddress(address)),
            Entry::Vacant(entry) => {
                association.registration = self.next_registration;
                self.next_registration = self.next_registration.wrapping_add(1);
                self.priority.push_back(address);
                Ok((entry.insert(association), &mut self.next_poll_serial))
            }
        }
    }

    /// Remove the association with `address`, failing its queued requests, and return its
    /// application
    pub(crate) fn remove(&mut self, address: EndpointAddress) -> Option<A> {
        // the next entry, which tells the requester of a time sync that failed to start, won't
        // find the association
        match self.deferred.take() {
            Some(Deferred::TimeSyncStart(deferred, failed)) if deferred.link() == address => {
                failed.fail_removed();
            }
            other => self.deferred = other,
        }
        self.priority.retain(|x| *x != address);
        let mut association = self.map.remove(&address)?;
        association.fail_queued_requests(TaskErrorDetail::NoSuchAssociation(address));
        Some(association.app)
    }

    /// Queue a user request on the association with `address`, or refuse it if the master has no
    /// such association, isn't communicating, or the association's queue is full, checked in that
    /// order. A refused request is completed with the matching error before this returns
    pub(crate) fn enqueue(
        &mut self,
        address: EndpointAddress,
        task: QueuedTask<A, S>,
    ) -> Result<(), TaskError> {
        match self.admit(address) {
            Ok(association) => {
                association.request_queue.push_back(task);
                Ok(())
            }
            Err(err) => {
                task.on_task_error(err);
                Err(err.into())
            }
        }
    }

    /// The association with `address`, if it can queue another user request: the master must be
    /// communicating, and the association's queue have room
    fn admit(
        &mut self,
        address: EndpointAddress,
    ) -> Result<&mut Association<A, S>, TaskErrorDetail> {
        let association = self
            .map
            .get_mut(&address)
            .ok_or(TaskErrorDetail::NoSuchAssociation(address))?;
        if !self.online {
            return Err(TaskErrorDetail::NoConnection);
        }
        if association.is_full() {
            return Err(TaskErrorDetail::TooManyRequests);
        }
        Ok(association)
    }

    /// The association registered as `id`, unless it was removed, even if another was added at
    /// its address since
    pub(crate) fn get_registered(
        &mut self,
        id: RegisteredDest,
    ) -> Result<&mut Association<A, S>, NoAssociation> {
        match self.map.get_mut(&id.link()) {
            Some(x) if x.registration == id.registration => Ok(x),
            _ => Err(NoAssociation { address: id.link() }),
        }
    }

    /// Whether the association registered as `id` is still there
    pub(crate) fn check_registered(&self, id: RegisteredDest) -> Result<(), NoAssociation> {
        match self.map.get(&id.link()) {
            Some(x) if x.registration == id.registration => Ok(()),
            _ => Err(NoAssociation { address: id.link() }),
        }
    }

    pub(crate) fn get_mut(
        &mut self,
        address: EndpointAddress,
    ) -> Result<&mut Association<A, S>, NoAssociation> {
        match self.map.get_mut(&address) {
            Some(x) => Ok(x),
            None => Err(NoAssociation { address }),
        }
    }

    /// Select the next task at the time the master was entered, and start it. A time sync that
    /// fails to start ends the scan, so the application's callbacks that reported it are a task
    /// boundary; the next scan, at the next entry, goes on from there.
    pub(crate) fn next_task(&mut self) -> Result<Next<AssociationTask<A, S>>, StartFailed> {
        let now = self.now;

        // user requests first
        for (index, address) in self.priority.iter().enumerate() {
            if let Some(association) = self.map.get_mut(address) {
                if let Some(task) = association.next_request() {
                    let task = start_task(association, now, task, &mut self.deferred)?;
                    // just before returning, move this session to last priority
                    if let Some(x) = self.priority.remove(index) {
                        self.priority.push_back(x);
                    }
                    return Ok(Next::Now(AssociationTask::new(
                        association.registered(),
                        task,
                    )));
                }
            }
        }

        // then each association's schedule
        let mut earliest: Option<MonotonicTime> = None;

        for (index, address) in self.priority.iter().enumerate() {
            if let Some(association) = self.map.get_mut(address) {
                match association.next_scheduled(now) {
                    Next::Now(task) => {
                        let started = start_task(association, now, task, &mut self.deferred);
                        // move this session to last priority, even if its time sync failed to
                        // start: the next scan then starts after it, so associations whose time
                        // syncs keep failing can't hold up the others
                        if let Some(x) = self.priority.remove(index) {
                            self.priority.push_back(x);
                        }
                        return Ok(Next::Now(AssociationTask::new(
                            association.registered(),
                            started?,
                        )));
                    }
                    Next::NotBefore(x) => earliest = Some(earliest.map_or(x, |e| e.min(x))),
                    Next::None => {}
                }
            }
        }

        Ok(match earliest {
            Some(x) => Next::NotBefore(x),
            None => Next::None,
        })
    }
}

/// Start a task, or report that it failed to start. Its requester is told at the next entry, so
/// an automatic time sync's retry counts from after the application's callbacks the failure ran
fn start_task<A: MasterApplication, S: Completions>(
    association: &mut Association<A, S>,
    now: Now,
    task: QueuedTask<A, S>,
    deferred: &mut Option<Deferred<TimeSyncSink<S>>>,
) -> Result<Task<A, S>, StartFailed> {
    association.start_task(now, task).map_err(|failed| {
        *deferred = Some(Deferred::TimeSyncStart(association.registered(), failed));
        StartFailed
    })
}

#[cfg(test)]
mod scheduler_tests;

#[cfg(test)]
mod retry_tests {
    use super::*;
    use core::time::Duration;

    #[test]
    fn retry_delays_too_long_to_represent_saturate() {
        let config = AssociationConfig {
            auto_tasks_retry_strategy: RetryStrategy::new(Duration::MAX, Duration::MAX),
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
