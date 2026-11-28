// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The master's solicited response reception (IEEE 1815-2012 6.3, Table 6-2): `Idle`,
//! `AwaitFirst` and `Assembly`, plus the wait for a link status response (clause 9). The
//! unsolicited reception states run per outstation, in `Association`.

use super::read::ReadOutcome;
use super::started::{LinkCheck, Started, TaskInfo, TaskMeta};
use crate::app::format::write;
use crate::app::parse::parser::Response;
use crate::app::{ControlField, FunctionCode, Sequence, Timeout};
use crate::master::association::{AssociationMap, MasterClock, Next};
use crate::master::error::TaskErrorKind;
use crate::master::extract::ProcessableResponse;
use crate::master::tasks::command_no_ack::CommandNoAckTask;
use crate::master::tasks::{
    AssociationTask, NonReadDone, NonReadStep, NonReadTask, ReadTask, RequestWriter, SolicitedTask,
    Task,
};
use crate::master::TaskType;
use crate::transport::{
    FragmentAddr, LinkLayerMessage, LinkLayerMessageType, Outbound, TransportResponse,
    TransportResponseError,
};
use crate::util::buffer::Buffer;
use crate::util::clock::MonotonicTime;
use crate::util::lifecycle::RunError;

/// Encapsulated master application-layer phase state machine.
///
/// All phase reads and transitions live in this module.
pub(super) struct Phase {
    state: State,
}

impl Phase {
    pub(super) fn idle() -> Self {
        Self {
            state: State::idle(),
        }
    }

    /// Fail the active task with `err`, wherever the phase holds it
    pub(super) fn reset<C: MasterClock>(
        &mut self,
        associations: &mut AssociationMap<C>,
        err: RunError,
    ) {
        let err = TaskErrorKind::from(err);
        match std::mem::replace(&mut self.state, State::idle()) {
            State::Waiting(waiting) => waiting.fail(associations, err),
            State::Staged(staged) => staged.fail(associations, err),
            State::InFlight => {}
        }
    }

    /// Drop the active task without reporting, as dropping the run future does
    pub(super) fn abandon(&mut self) {
        self.state = State::idle();
    }

    /// The task the phase is running, for its tracing span
    pub(super) fn task_info(&self) -> Option<TaskInfo> {
        match &self.state {
            State::Waiting(waiting) => waiting.task_info(),
            State::Staged(staged) => staged.task_info(),
            State::InFlight => None,
        }
    }

    /// Expire a passed deadline, start the next task, and stage what to transmit.
    ///
    /// A returned [`PollOutcome::Transmit`] leaves its transmission staged while the transmit
    /// token is held, until [`Self::sent`] commits the post-send phase. If the token is dropped
    /// instead, the next `poll` offers the transmission again.
    pub(super) fn poll<'a, C: MasterClock>(
        &mut self,
        tx: &'a mut Buffer,
        associations: &mut AssociationMap<C>,
    ) -> PollOutcome<'a> {
        let (staged, span) = match self.begin() {
            Active::Staged(staged) => {
                let span = TaskInfo::span(staged.task_info());
                (staged, span)
            }
            Active::Waiting(waiting) => match waiting.on_poll(associations) {
                Polled::Wait(waiting, deadline) => {
                    self.state = State::Waiting(waiting);
                    return PollOutcome::Wait(deadline);
                }
                Polled::Started(State::Staged(staged), span) => (staged, span),
                Polled::Started(state, _) => return self.next_task_now(state, associations),
            },
        };

        // the task's span covers its start and each format of its requests
        let _entered = span.enter();
        match staged.outbound(tx) {
            Ok(outbound) => {
                self.state = State::Staged(staged);
                PollOutcome::Transmit(outbound)
            }
            Err(err) => {
                staged.fail(associations, err);
                self.next_task_now(State::idle(), associations)
            }
        }
    }

    /// Process one fragment or link-layer message, leaving `self` in [`State::InFlight`] while
    /// awaiting callbacks
    pub(super) async fn input<C: MasterClock>(
        &mut self,
        associations: &mut AssociationMap<C>,
        input: TransportResponse<'_>,
    ) {
        credit_link_activity(associations, &input);
        self.state = match self.begin() {
            Active::Waiting(waiting) => waiting.on_input(associations, input).await,
            Active::Staged(staged) => {
                tracing::warn!("ignoring input while a transmission is staged");
                State::Staged(staged)
            }
        };
    }

    /// Commit the post-send transition once the transmission [`Self::poll`] returned finishes
    /// writing. The transmit token's borrow keeps the phase staged until then.
    pub(super) fn sent<C: MasterClock>(&mut self, associations: &mut AssociationMap<C>) {
        if let State::Staged(staged) = std::mem::replace(&mut self.state, State::InFlight) {
            self.state = staged.on_sent(associations);
        }
    }

    /// Take the active state out, leaving [`State::InFlight`] in place. If a previous `input` was
    /// dropped while in flight, its task was dropped with it, so the phase is idle.
    fn begin(&mut self) -> Active {
        match std::mem::replace(&mut self.state, State::InFlight) {
            State::Waiting(waiting) => Active::Waiting(waiting),
            State::Staged(staged) => Active::Staged(staged),
            State::InFlight => {
                tracing::warn!("recovering master core after abandoned operation");
                Active::Waiting(Waiting::Idle)
            }
        }
    }

    /// Return to the scheduler at once, after the driver's select, which runs before the next task
    fn next_task_now<'a, C: MasterClock>(
        &mut self,
        state: State,
        associations: &AssociationMap<C>,
    ) -> PollOutcome<'a> {
        self.state = state;
        PollOutcome::Wait(Some(associations.clock().now()))
    }
}

/// Outcome of [`Phase::poll`] for [`super::core::MasterCore`] to wrap into [`super::core::Output`]
pub(super) enum PollOutcome<'a> {
    Wait(Option<MonotonicTime>),
    Transmit(Outbound<'a>),
}

/// What [`Waiting::on_poll`] did
enum Polled {
    /// keep waiting, until the deadline if there is one
    Wait(Waiting, Option<MonotonicTime>),
    /// started a task, in the task's span
    Started(State, tracing::Span),
}

enum State {
    Waiting(Waiting),
    Staged(StagedTx),
    /// Placeholder while [`Phase::input`] owns the state. Observed at entry to `poll` or `input`,
    /// it means that `input` was dropped without completing
    InFlight,
}

/// Active (non-in-flight) state
enum Active {
    Waiting(Waiting),
    Staged(StagedTx),
}

impl State {
    fn idle() -> Self {
        Self::Waiting(Waiting::Idle)
    }

    /// Transmit `confirm` to `to` if there is one, then continue with `then`
    fn confirm_then<C: MasterClock>(
        confirm: Option<ControlField>,
        to: FragmentAddr,
        then: Then,
        associations: &mut AssociationMap<C>,
    ) -> Self {
        match confirm {
            Some(control) => Self::Staged(StagedTx::Confirm { to, control, then }),
            None => then.proceed(associations),
        }
    }

    /// Stage a task's next request, consuming the association's next sequence
    fn request<C: MasterClock>(
        task: Started<SolicitedTask>,
        associations: &mut AssociationMap<C>,
    ) -> Self {
        match associations.get_mut(task.meta.dest.link) {
            Ok(assoc) => Self::Staged(StagedTx::Request {
                seq: assoc.increment_seq(),
                task,
            }),
            Err(err) => {
                task.fail(associations, err.into());
                Self::idle()
            }
        }
    }
}

/// When a task stops waiting for a response
#[derive(Copy, Clone)]
struct Deadline {
    at: MonotonicTime,
    timeout: Timeout,
}

impl Deadline {
    /// The deadline for a response to what was just written to `dest`
    fn after_write<C: MasterClock>(
        associations: &AssociationMap<C>,
        dest: FragmentAddr,
    ) -> Result<Self, TaskErrorKind> {
        let timeout = associations.get_timeout(dest.link)?;
        Ok(Self {
            at: timeout.deadline(associations.clock().now()),
            timeout,
        })
    }

    fn expired(self) -> TaskErrorKind {
        tracing::warn!("no response within timeout: {}", self.timeout);
        TaskErrorKind::ResponseTimeout
    }
}

/// Phase with no transmission staged: waiting on input, timers, or handle messages
enum Waiting {
    Idle,
    AwaitFirst {
        task: Started<SolicitedTask>,
        seq: Sequence,
        deadline: Deadline,
    },
    Assembly {
        read: ReadProgress,
        deadline: Deadline,
    },
    AwaitLinkStatus {
        check: LinkCheck,
        deadline: Deadline,
    },
}

impl Waiting {
    fn task_info(&self) -> Option<TaskInfo> {
        match self {
            Self::Idle => None,
            Self::AwaitFirst { task, .. } => Some(task.meta.info()),
            Self::Assembly { read, .. } => Some(read.read.meta.info()),
            Self::AwaitLinkStatus { check, .. } => Some(check.info()),
        }
    }

    fn deadline(&self) -> Option<Deadline> {
        match self {
            Self::Idle => None,
            Self::AwaitFirst { deadline, .. }
            | Self::Assembly { deadline, .. }
            | Self::AwaitLinkStatus { deadline, .. } => Some(*deadline),
        }
    }

    fn fail<C: MasterClock>(self, associations: &mut AssociationMap<C>, err: TaskErrorKind) {
        match self {
            Self::Idle => {}
            Self::AwaitFirst { task, .. } => task.fail(associations, err),
            Self::Assembly { read, .. } => read.read.fail(associations, err),
            Self::AwaitLinkStatus { check, .. } => check.fail(err),
        }
    }

    /// Expire a passed deadline, or take one step of the scheduler when idle
    fn on_poll<C: MasterClock>(self, associations: &mut AssociationMap<C>) -> Polled {
        let Some(deadline) = self.deadline() else {
            return Self::idle_poll(associations);
        };
        if !associations.clock().has_reached(deadline.at) {
            return Polled::Wait(self, Some(deadline.at));
        }
        TaskInfo::span(self.task_info()).in_scope(|| self.fail(associations, deadline.expired()));
        Self::idle_poll(associations)
    }

    fn idle_poll<C: MasterClock>(associations: &mut AssociationMap<C>) -> Polled {
        match associations.next_task() {
            Next::Now(task) => {
                let span = TaskInfo::span(Some(TaskInfo {
                    id: task.details.get_id(),
                    dest: task.dest,
                }));
                let state = span.in_scope(|| start(task, associations));
                Polled::Started(state, span)
            }
            Next::NotBefore(time) => Polled::Wait(Self::Idle, Some(time)),
            Next::None => Polled::Wait(Self::Idle, None),
        }
    }

    async fn on_input<C: MasterClock>(
        self,
        associations: &mut AssociationMap<C>,
        input: TransportResponse<'_>,
    ) -> State {
        match input {
            TransportResponse::Response(source, response) => {
                self.on_response(associations, source, response).await
            }
            TransportResponse::LinkLayerMessage(msg) => self.on_link_message(msg),
            TransportResponse::Error(source, err) => self.on_malformed(associations, source, err),
        }
    }

    async fn on_response<C: MasterClock>(
        self,
        associations: &mut AssociationMap<C>,
        source: FragmentAddr,
        response: Response<'_>,
    ) -> State {
        match self {
            Self::AwaitLinkStatus { check, deadline } => {
                // any fragment from the outstation being checked fails the check, once processed
                let confirm = handle_fragment_while_idle(associations, source, response).await;
                let then = if source.link == check.dest.link {
                    Then::Finish(Ending::LinkStatus(check))
                } else {
                    Then::Wait(Self::AwaitLinkStatus { check, deadline })
                };
                State::confirm_then(confirm, source, then, associations)
            }
            waiting if response.header.function.is_unsolicited() => {
                let confirm = handle_unsolicited(associations, source, response).await;
                State::confirm_then(confirm, source, Then::Wait(waiting), associations)
            }
            Self::Idle => {
                warn_unexpected(response);
                State::idle()
            }
            Self::AwaitFirst {
                task,
                seq,
                deadline,
            } => {
                if !is_response_to(task.meta.dest, seq, source, response) {
                    return State::Waiting(Self::AwaitFirst {
                        task,
                        seq,
                        deadline,
                    });
                }
                let Started { task, meta } = task;
                match task {
                    SolicitedTask::Read(read) => {
                        let read = ReadProgress {
                            read: Started { task: read, meta },
                            outcome: ReadOutcome::default(),
                            seq,
                        };
                        read.on_fragment(associations, response, true).await
                    }
                    SolicitedTask::NonRead(task) => {
                        let task = Started { task, meta };
                        on_non_read_response(task, seq, associations, response).await
                    }
                }
            }
            Self::Assembly { read, deadline } => {
                if !is_response_to(read.read.meta.dest, read.seq, source, response) {
                    return State::Waiting(Self::Assembly { read, deadline });
                }
                read.on_fragment(associations, response, false).await
            }
        }
    }

    fn on_link_message(self, msg: LinkLayerMessage) -> State {
        match self {
            Self::AwaitLinkStatus { check, .. }
                if msg.source == check.dest.link
                    && msg.message == LinkLayerMessageType::LinkStatusResponse =>
            {
                check.complete();
                State::idle()
            }
            waiting => State::Waiting(waiting),
        }
    }

    /// A malformed fragment from the awaited outstation fails the task. One from another source,
    /// or one while idle, is dropped
    fn on_malformed<C: MasterClock>(
        self,
        associations: &mut AssociationMap<C>,
        source: FragmentAddr,
        err: TransportResponseError,
    ) -> State {
        match self {
            Self::AwaitFirst { task, .. } if fails_task(source, task.meta.dest) => {
                task.fail(associations, err.into());
                State::idle()
            }
            Self::Assembly { read, .. } if fails_task(source, read.read.meta.dest) => {
                read.read.fail(associations, err.into());
                State::idle()
            }
            Self::AwaitLinkStatus { check, .. } if fails_task(source, check.dest) => {
                check.fail(TaskErrorKind::UnexpectedResponseHeaders);
                State::idle()
            }
            waiting => State::Waiting(waiting),
        }
    }
}

/// Start the task the scheduler returned, staging its first request
fn start<C: MasterClock>(task: AssociationTask, associations: &mut AssociationMap<C>) -> State {
    let AssociationTask { dest, details } = task;
    match details {
        Task::Solicited(task) => {
            let (task_type, function) = task.identity();
            let meta = TaskMeta::new(dest, task_type, function);
            meta.notify_start(associations);
            State::request(Started { task, meta }, associations)
        }
        Task::NoResponse(task) => {
            let meta = TaskMeta::new(dest, TaskType::Command, task.function());
            meta.notify_start(associations);
            let task = Started { task, meta };
            match associations.get_mut(dest.link) {
                Ok(assoc) => State::Staged(StagedTx::NoResponse {
                    seq: assoc.increment_seq(),
                    task,
                }),
                Err(err) => {
                    task.fail(associations, err.into());
                    State::idle()
                }
            }
        }
        Task::LinkStatus(promise) => {
            tracing::info!("sending link status request (for {})", dest.link);
            State::Staged(StagedTx::LinkStatus(LinkCheck { promise, dest }))
        }
    }
}

/// A transmission and what follows once it's written. It stays in the phase while a write is
/// underway, until [`Phase::sent`] commits it.
enum StagedTx {
    /// a request whose response the task waits for
    Request {
        task: Started<SolicitedTask>,
        seq: Sequence,
    },
    /// a command that completes once it's written
    NoResponse {
        task: Started<CommandNoAckTask>,
        seq: Sequence,
    },
    LinkStatus(LinkCheck),
    Confirm {
        to: FragmentAddr,
        control: ControlField,
        then: Then,
    },
}

impl StagedTx {
    fn task_info(&self) -> Option<TaskInfo> {
        match self {
            Self::Request { task, .. } => Some(task.meta.info()),
            Self::NoResponse { task, .. } => Some(task.meta.info()),
            Self::LinkStatus(check) => Some(check.info()),
            Self::Confirm { then, .. } => then.task_info(),
        }
    }

    /// Format the transmission into `tx`
    fn outbound<'a>(&self, tx: &'a mut Buffer) -> Result<Outbound<'a>, TaskErrorKind> {
        let (destination, len) = match self {
            Self::Request { task, seq } => (task.meta.dest, format(tx, *seq, &task.task)?),
            Self::NoResponse { task, seq } => (task.meta.dest, format(tx, *seq, &task.task)?),
            Self::Confirm { to, control, .. } => {
                let mut cursor = tx.write_cursor();
                write::start_request(*control, FunctionCode::Confirm, &mut cursor)?;
                (*to, cursor.written().len())
            }
            Self::LinkStatus(check) => {
                return Ok(Outbound::LinkStatusRequest {
                    destination: check.dest,
                });
            }
        };
        let bytes = tx.get(len).ok_or(TaskErrorKind::WriteError)?;
        Ok(Outbound::Fragment { destination, bytes })
    }

    fn fail<C: MasterClock>(self, associations: &mut AssociationMap<C>, err: TaskErrorKind) {
        match self {
            Self::Request { task, .. } => task.fail(associations, err),
            Self::NoResponse { task, .. } => task.fail(associations, err),
            Self::LinkStatus(check) => check.fail(err),
            Self::Confirm { then, .. } => then.fail(associations, err),
        }
    }

    /// Commit the transition once this transmission is written
    fn on_sent<C: MasterClock>(self, associations: &mut AssociationMap<C>) -> State {
        match self {
            Self::Request { task, seq } => {
                match Deadline::after_write(associations, task.meta.dest) {
                    Ok(deadline) => State::Waiting(Waiting::AwaitFirst {
                        task,
                        seq,
                        deadline,
                    }),
                    Err(err) => {
                        task.fail(associations, err);
                        State::idle()
                    }
                }
            }
            Self::NoResponse { task, seq } => {
                task.complete(associations, seq);
                State::idle()
            }
            Self::LinkStatus(check) => match Deadline::after_write(associations, check.dest) {
                Ok(deadline) => State::Waiting(Waiting::AwaitLinkStatus { check, deadline }),
                Err(err) => {
                    check.fail(err);
                    State::idle()
                }
            },
            Self::Confirm { then, .. } => then.proceed(associations),
        }
    }
}

/// Format a request with `seq` into `tx`, returning its length
fn format<T: RequestWriter>(
    tx: &mut Buffer,
    seq: Sequence,
    request: &T,
) -> Result<usize, TaskErrorKind> {
    let mut cursor = tx.write_cursor();
    let mut writer =
        write::start_request(ControlField::request(seq), request.function(), &mut cursor)?;
    request.write(&mut writer)?;
    Ok(cursor.written().len())
}

/// What follows a confirm, or the response that needed none
enum Then {
    /// an unsolicited confirm resumes the same state and deadline
    Wait(Waiting),
    /// a non-final read fragment: the next fragment has the next sequence
    Assemble(ReadProgress),
    /// a non-read task's next request
    Send(Started<NonReadTask>),
    /// the task completes
    Finish(Ending),
}

impl Then {
    fn task_info(&self) -> Option<TaskInfo> {
        match self {
            Self::Wait(waiting) => waiting.task_info(),
            Self::Assemble(read) | Self::Finish(Ending::Read(read)) => Some(read.read.meta.info()),
            Self::Send(task) => Some(task.meta.info()),
            Self::Finish(Ending::NonRead(task, _)) => Some(task.meta.info()),
            Self::Finish(Ending::LinkStatus(check)) => Some(check.info()),
        }
    }

    fn proceed<C: MasterClock>(self, associations: &mut AssociationMap<C>) -> State {
        match self {
            Self::Wait(waiting) => State::Waiting(waiting),
            Self::Assemble(read) => read.await_next(associations),
            Self::Send(task) => {
                let task = Started {
                    task: SolicitedTask::NonRead(task.task),
                    meta: task.meta,
                };
                State::request(task, associations)
            }
            Self::Finish(ending) => {
                ending.complete(associations);
                State::idle()
            }
        }
    }

    fn fail<C: MasterClock>(self, associations: &mut AssociationMap<C>, err: TaskErrorKind) {
        match self {
            Self::Wait(waiting) => waiting.fail(associations, err),
            Self::Assemble(read) | Self::Finish(Ending::Read(read)) => {
                read.read.fail(associations, err)
            }
            Self::Send(task) => task.fail(associations, err),
            Self::Finish(Ending::NonRead(task, _)) => task.fail(associations, err),
            Self::Finish(Ending::LinkStatus(check)) => check.fail(err),
        }
    }
}

/// How a task that handled its last response completes
enum Ending {
    Read(ReadProgress),
    /// with the sequence of its last request
    NonRead(Started<NonReadDone>, Sequence),
    /// a fragment from the outstation being checked fails the check
    LinkStatus(LinkCheck),
}

impl Ending {
    fn complete<C: MasterClock>(self, associations: &mut AssociationMap<C>) {
        match self {
            Self::Read(read) => read.read.complete(associations, &read.outcome, read.seq),
            Self::NonRead(task, seq) => task.complete(associations, seq),
            Self::LinkStatus(check) => check.fail(TaskErrorKind::UnexpectedResponseHeaders),
        }
    }
}

/// A read and what its fragments delivered so far, expecting a fragment with `seq`
struct ReadProgress {
    read: Started<ReadTask>,
    outcome: ReadOutcome,
    seq: Sequence,
}

impl ReadProgress {
    /// Process a fragment with the expected sequence; `first` if it answers the request
    async fn on_fragment<C: MasterClock>(
        mut self,
        associations: &mut AssociationMap<C>,
        response: Response<'_>,
        first: bool,
    ) -> State {
        if let Err(err) = self.process(associations, response, first).await {
            self.read.fail(associations, err);
            return State::idle();
        }
        let control = response.header.control;
        let confirm = control.con.then(|| ControlField::request(self.seq));
        let dest = self.read.meta.dest;
        let then = if control.fin {
            Then::Finish(Ending::Read(self))
        } else {
            Then::Assemble(self)
        };
        State::confirm_then(confirm, dest, then, associations)
    }

    async fn process<C: MasterClock>(
        &mut self,
        associations: &mut AssociationMap<C>,
        response: Response<'_>,
        first: bool,
    ) -> Result<(), TaskErrorKind> {
        let control = response.header.control;
        if control.fir && !first {
            return Err(TaskErrorKind::UnexpectedFir);
        }
        if !control.fir && first {
            return Err(TaskErrorKind::NeverReceivedFir);
        }
        if !control.fin && !control.con {
            return Err(TaskErrorKind::NonFinWithoutCon);
        }

        // a response with IIN2 errors is still processed, and the errors decide the outcome at the end
        let association = associations.get_mut(self.read.meta.dest.link)?;
        association.process_iin(response.header.iin);
        let objects = ProcessableResponse::new(response.objects).inspect_err(|err| {
            tracing::warn!("discarding response: {err}");
        })?;
        let delivered = association
            .deliver_read_response(&mut self.read.task, response.header, objects)
            .await;
        self.outcome.add(response.header.iin, delivered);
        Ok(())
    }

    /// Wait for the next fragment, with the next sequence
    fn await_next<C: MasterClock>(mut self, associations: &mut AssociationMap<C>) -> State {
        let dest = self.read.meta.dest;
        let next = associations
            .get_mut(dest.link)
            .map(|assoc| assoc.increment_seq())
            .map_err(TaskErrorKind::from)
            .and_then(|seq| Ok((seq, Deadline::after_write(associations, dest)?)));
        match next {
            Ok((seq, deadline)) => {
                self.seq = seq;
                State::Waiting(Waiting::Assembly {
                    read: self,
                    deadline,
                })
            }
            Err(err) => {
                self.read.fail(associations, err);
                State::idle()
            }
        }
    }
}

/// Handle the response to a non-read task's request with sequence `seq`
async fn on_non_read_response<C: MasterClock>(
    task: Started<NonReadTask>,
    seq: Sequence,
    associations: &mut AssociationMap<C>,
    response: Response<'_>,
) -> State {
    if !response.header.control.is_fir_and_fin() {
        task.fail(associations, TaskErrorKind::MultiFragmentResponse);
        return State::idle();
    }

    // a response for a removed association isn't processed, so it isn't confirmed
    let association = match associations.get_mut(task.meta.dest.link) {
        Ok(association) => association,
        Err(err) => {
            task.fail(associations, err.into());
            return State::idle();
        }
    };

    let Started { task, meta } = task;
    let iin = response.header.iin;
    association.process_iin(iin);
    let step = if iin.has_bad_request_error() {
        NonReadStep::Done(NonReadDone::Failed(
            task,
            TaskErrorKind::RejectedByIin2(iin),
        ))
    } else {
        association.handle_non_read_response(task, response).await
    };

    let then = match step {
        NonReadStep::Next(task) => Then::Send(Started { task, meta }),
        NonReadStep::Done(done) => Then::Finish(Ending::NonRead(Started { task: done, meta }, seq)),
    };
    let confirm = (response.header.control.con && response.objects.is_ok())
        .then(|| ControlField::request(seq));
    State::confirm_then(confirm, meta.dest, then, associations)
}

/// Process an unsolicited response, returning the confirm to send if it needs one
async fn handle_unsolicited<C: MasterClock>(
    associations: &mut AssociationMap<C>,
    source: FragmentAddr,
    response: Response<'_>,
) -> Option<ControlField> {
    let Ok(association) = associations.get_mut(source.link) else {
        tracing::warn!(
            "received unsolicited response from unknown address: {}",
            source.link
        );
        return None;
    };

    association.process_iin(response.header.iin);
    let valid = association.handle_unsolicited_response(&response).await;

    // confirm if required and the response wasn't ignored
    (valid && response.header.control.con)
        .then(|| ControlField::unsolicited(response.header.control.seq))
}

/// Process a fragment no task is waiting for, returning the confirm to send if it needs one
async fn handle_fragment_while_idle<C: MasterClock>(
    associations: &mut AssociationMap<C>,
    source: FragmentAddr,
    response: Response<'_>,
) -> Option<ControlField> {
    if response.header.function.is_unsolicited() {
        return handle_unsolicited(associations, source, response).await;
    }
    warn_unexpected(response);
    None
}

fn warn_unexpected(response: Response<'_>) {
    tracing::warn!(
        "unexpected response with sequence: {}",
        response.header.control.seq.value()
    )
}

/// Whether a solicited response from `source` with its sequence answers the request with `seq` to
/// `dest`. Responses from other sources or with other sequence numbers are ignored
fn is_response_to(
    dest: FragmentAddr,
    seq: Sequence,
    source: FragmentAddr,
    response: Response<'_>,
) -> bool {
    if source.link != dest.link {
        tracing::debug!(
            "Received response from {} while expecting response from {}",
            source.link,
            dest.link
        );
        return false;
    }

    if response.header.control.seq != seq {
        tracing::warn!(
            "response with seq: {} doesn't match expected seq: {}",
            response.header.control.seq.value(),
            seq.value()
        );
        return false;
    }

    true
}

/// Whether a malformed fragment from `source` fails a task waiting on `destination`. One from
/// another source is dropped.
fn fails_task(source: FragmentAddr, destination: FragmentAddr) -> bool {
    if source.link == destination.link {
        return true;
    }
    tracing::debug!(
        "ignoring malformed fragment from {} while expecting response from {}",
        source.link,
        destination.link
    );
    false
}

/// Credit link activity to the source of a fragment or link-layer message. A fragment that isn't a
/// valid response isn't credited
fn credit_link_activity<C: MasterClock>(
    associations: &mut AssociationMap<C>,
    input: &TransportResponse<'_>,
) {
    let source = match input {
        TransportResponse::Response(source, _) => source.link,
        TransportResponse::LinkLayerMessage(msg) => msg.source,
        TransportResponse::Error(..) => return,
    };
    if let Ok(association) = associations.get_mut(source) {
        association.on_link_activity();
    }
}
