// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The master's solicited response reception (IEEE 1815-2012 6.3, Table 6-2): `Idle`,
//! `AwaitFirst` and `Assembly`, plus the wait for a link status response (clause 9). The
//! unsolicited reception states run per outstation, in `Association`.

use super::read::ReadOutcome;
use super::started::{LinkCheck, Started, TaskMeta};
use crate::app::parse::options::ParseOptions;
use crate::app::parse::parser::parse_fragment;
use crate::app::request::format::start_request;
use crate::app::response::parse::Response;
use crate::app::{ControlField, FunctionCode, Period, Sequence};
use crate::decode::AppDecodeLevel;
use crate::driver::token::PollOutcome;
use crate::fmt::Span;
use crate::link::EndpointAddress;
use crate::link::error::{LinkFault, LogicError};
use crate::master::association::{AssociationMap, Next as Scheduled};
use crate::master::buffer::Buffer;
use crate::master::completion::Completions;
use crate::master::error::TaskErrorDetail;
use crate::master::extract::ProcessableResponse;
use crate::master::tasks::command_no_ack::CommandNoAckTask;
use crate::master::tasks::time::{PendingTimeSync, TimeSyncSink};
use crate::master::tasks::{
    AssociationTask, NonReadTask, ReadTask, RequestWriter, Responded, SolicitedTask, Task,
    TaskSink, proceed,
};
use crate::master::{MasterApplication, TaskType};
use crate::transport::reader::{Frame, Receiver, Stack};
use crate::transport::writer::Transmission;
use crate::transport::{Fragment, FragmentAddr, LinkLayerMessage, LinkLayerMessageType, Outbound};
use crate::util::clock::{MonotonicTime, Now};

/// The span of no task
static NO_TASK: Span = Span::none();

/// Encapsulated master application-layer phase state machine.
///
/// All phase reads and transitions live in this module. What it does for a task runs in the
/// task's span, which the task's states carry, up to the write of its last confirm.
pub(super) struct Phase<A: MasterApplication, S: Completions> {
    state: State<A, S>,
}

#[cfg_attr(feature = "blocking", maybe_async::must_be_sync)]
impl<A: MasterApplication, S: Completions> Phase<A, S> {
    /// No task: the first poll runs the scheduler
    pub(super) fn new() -> Self {
        Self { state: State::Idle }
    }

    /// The span of the task the phase holds, or none
    pub(super) fn span(&self) -> &Span {
        match &self.state {
            State::Idle | State::Sent => &NO_TASK,
            State::Waiting(_, span) | State::Staged(_, span) | State::Sending(_, span) => span,
        }
    }

    /// Settle the task wherever the phase holds it, as the session ends with `err`, ending its span
    /// with it: a read whose last fragment was processed, or whose handler aborted it on a
    /// fragment, with only the confirm of that unsent, keeps its outcome, and any other task
    /// fails with `err`
    pub(super) fn settle(&mut self, associations: &mut AssociationMap<A, S>, err: TaskErrorDetail) {
        match self.take() {
            State::Idle | State::Sent => {}
            State::Waiting(waiting, _) => waiting.fail(associations, err),
            State::Staged(staged, _) => staged.settle(associations, err),
            State::Sending(sending, _) => sending.tx.settle(associations, err),
        }
    }

    /// Settle what the phase holds for the association with `address`, which was removed: its task
    /// fails, or a read whose last fragment was processed, or whose handler aborted it on a
    /// fragment, keeps its outcome if only the confirm of that is unsent. A transmission for it is
    /// dropped, even partly written, so the peer drops a fragment it got part of. A request already written keeps its response window, without its
    /// task. Dropping the confirm of an unsolicited response leaves what the master was doing as
    /// it was, and another association's confirm is kept, though the task behind it fails. What
    /// is left without a task drops the failed task's span, so later input isn't logged under it
    pub(super) fn remove(
        &mut self,
        address: EndpointAddress,
        associations: &mut AssociationMap<A, S>,
    ) {
        let span = self.span().clone();
        span.in_scope(|| self.drop_task_of(address, associations));
    }

    /// [`Self::remove`], in the span of the task in progress
    fn drop_task_of(&mut self, address: EndpointAddress, associations: &mut AssociationMap<A, S>) {
        let state = match self.take() {
            State::Waiting(waiting, span) => {
                State::Waiting(waiting.remove(address, associations), span)
            }
            State::Staged(staged, span) => match staged.remove(address, associations) {
                Settled::Kept(staged) => State::Staged(staged, span),
                Settled::Dropped(next) => next.with(span),
            },
            State::Sending(sending, span) => match sending.tx.remove(address, associations) {
                Settled::Kept(tx) => State::Sending(Sending { tx, ..sending }, span),
                Settled::Dropped(next) => next.with(span),
            },
            State::Idle => State::Idle,
            State::Sent => State::Sent,
        };
        self.state = state.without_task_span();
    }

    /// Have `stack` process the frames read so far, then expire a passed deadline, or start the
    /// next task, and have `stack` offer the next frame of what is staged.
    ///
    /// The frames go first in the states that take input, idle and waiting: before the scheduler
    /// runs, and before a response's deadline is checked. So a response that was read in time
    /// isn't failed by a poll that comes late, and nothing starts ahead of a link-layer reply
    /// that a frame owes. A transmission that is staged or being sent goes before them.
    ///
    /// A task that fails here, and a time sync that fails to start, ran the application's
    /// callbacks, so nothing is scheduled after them at a time from before them: the poll returns
    /// a wait that ends at the time the master was entered at, for the next poll to go on with
    /// the time it brings. So does the poll after a command that completed when it was written,
    /// before the scheduler starts the next task.
    ///
    /// A staged transmission is formatted into `tx` once, the first time it's polled: a request
    /// that can't be formatted fails its task then. Its frames are then formatted from `tx`, one
    /// per poll. A returned [`PollOutcome::Transmit`] leaves the transmission in the phase until
    /// [`Self::written`] commits the post-send phase once its last frame is written. Until then,
    /// the next `poll` offers its frames from where they got, the same frame again if it wasn't
    /// written.
    pub(super) fn poll(
        &mut self,
        tx: &mut Buffer,
        stack: &mut Stack,
        source: EndpointAddress,
        associations: &mut AssociationMap<A, S>,
    ) -> PollOutcome {
        if self.takes_input()
            && let Some(outcome) = self.span().in_scope(|| PollOutcome::received(stack))
        {
            return outcome;
        }
        let (staged, span) = match self.take() {
            State::Idle => match start(stack, associations) {
                Ok(started) => started,
                Err(outcome) => return outcome,
            },
            State::Sent => return due(stack, associations),
            // a transmission that has started offers its next frame, from where it got
            State::Sending(sending, span) => {
                return self.offer(sending, span, tx, stack, source, associations);
            }
            State::Staged(staged, span) => (staged, span),
            State::Waiting(waiting, span) => {
                let deadline = waiting.deadline();
                if associations.now().monotonic < deadline.at {
                    self.state = State::Waiting(waiting, span);
                    return PollOutcome::Wait(Some(deadline.at));
                }
                span.in_scope(|| waiting.fail(associations, deadline.expired()));
                return due(stack, associations);
            }
        };
        let Some(sending) = span.in_scope(|| staged.format(tx, associations)) else {
            return due(stack, associations);
        };
        self.offer(sending, span, tx, stack, source, associations)
    }

    /// Have `stack` offer the next frame of `sending`, from the fragment `tx` holds, in `span`, and
    /// keep `sending` in the phase until its last frame is written
    fn offer(
        &mut self,
        mut sending: Sending<A, S>,
        span: Span,
        tx: &Buffer,
        stack: &mut Stack,
        source: EndpointAddress,
        associations: &mut AssociationMap<A, S>,
    ) -> PollOutcome {
        match span.in_scope(|| sending.next_frame(tx, stack, source)) {
            Ok(frame) => {
                self.state = State::Sending(sending, span);
                PollOutcome::Transmit(frame)
            }
            // unreachable: the fragment is what the serializer wrote into `tx`, and a frame of it
            // fits the formatter's buffer. Like the outstation's, the transmission is dropped,
            // failing its task with the fault, and the session goes on
            Err(fault) => {
                span.in_scope(|| {
                    error!("unable to format staged transmission: {fault}");
                    sending
                        .tx
                        .settle(associations, TaskErrorDetail::Link(fault));
                });
                due(stack, associations)
            }
        }
    }

    /// Process the fragment or link-layer message `receiver` has ready, if any, parsing a fragment
    /// with `options` and logging it at `level`, in the span of the task the phase holds. It's
    /// taken when the future is first polled. The phase is idle while it awaits callbacks: if the
    /// future is dropped, the task it holds is dropped with it, and its span
    pub(super) fn input<'a>(
        &'a mut self,
        associations: &'a mut AssociationMap<A, S>,
        receiver: &'a mut Receiver,
        options: ParseOptions,
        level: AppDecodeLevel,
    ) -> impl Future<Output = ()> + 'a {
        async move {
            let span = self.span().clone();
            in_span!(
                span,
                self.input_in_span(associations, receiver, options, level)
            );
        }
    }

    async fn input_in_span(
        &mut self,
        associations: &mut AssociationMap<A, S>,
        receiver: &mut Receiver,
        options: ParseOptions,
        level: AppDecodeLevel,
    ) {
        let Some(input) = take_input(associations, receiver, options, level) else {
            return;
        };
        if let State::Idle = self.state {
            self.state = on_idle_input(associations, input).await.with(Span::none());
            return;
        }
        // unreachable unless waiting: input comes only out of a poll, which hands it over
        // only while idle or waiting
        let Some((waiting, span)) = self.take_waiting() else {
            return;
        };
        let next = match input {
            Input::Response(source, response) => {
                waiting.on_response(associations, source, response).await
            }
            Input::LinkLayerMessage(msg) => waiting.on_link_message(msg),
            Input::Malformed(source) => waiting.on_malformed(associations, source),
        };
        self.state = next.with(span);
    }

    /// The frame [`Self::poll`] returned was written at `now`. Returns true while the
    /// transmission continues; after its last frame, commits the post-send transition. The
    /// transmit token's borrow keeps the transmission in the phase until then.
    pub(super) fn written(&mut self, associations: &mut AssociationMap<A, S>, now: Now) -> bool {
        if let State::Sending(sending, _) = &mut self.state
            && let Some(next) = sending.frames.written()
        {
            sending.frames = next;
            return true;
        }
        match self.take() {
            State::Sending(sending, span) => {
                let next = span.in_scope(|| {
                    associations.enter(now);
                    sending.tx.on_sent(associations)
                });
                self.state = next.with(span);
            }
            // unreachable: a frame is written only while a transmission is being sent
            state => self.state = state,
        }
        false
    }

    /// Whether the phase takes input: while idle or waiting, with no transmission staged
    fn takes_input(&self) -> bool {
        match self.state {
            State::Idle | State::Waiting(..) => true,
            State::Sent | State::Staged(..) | State::Sending(..) => false,
        }
    }

    /// Take the state out, leaving the phase idle until it's put back
    fn take(&mut self) -> State<A, S> {
        core::mem::replace(&mut self.state, State::Idle)
    }

    /// Take out the task waiting for a response, if that's what the phase holds, with its span,
    /// leaving the phase idle until it's put back
    fn take_waiting(&mut self) -> Option<(Waiting<A, S>, Span)> {
        match self.take() {
            State::Waiting(waiting, span) => Some((waiting, span)),
            state => {
                self.state = state;
                None
            }
        }
    }
}

/// Take the fragment or link-layer message `receiver` has ready, if any, parsing a fragment with
/// `options` and logging it at `level`, and credit its source with link activity
fn take_input<'a, A: MasterApplication, S: Completions>(
    associations: &mut AssociationMap<A, S>,
    receiver: &'a mut Receiver,
    options: ParseOptions,
    level: AppDecodeLevel,
) -> Option<Input<'a>> {
    let input = match receiver.pop_message() {
        Some(msg) => Input::LinkLayerMessage(msg),
        None => Input::parse(receiver.pop_fragment()?, options, level),
    };
    credit_link_activity(associations, &input);
    Some(input)
}

/// Run the scheduler and start the task it picks, in that task's span, staging its first request,
/// which is returned with the span, or return what the I/O loop does instead
fn start<A: MasterApplication, S: Completions>(
    stack: &mut Stack,
    associations: &mut AssociationMap<A, S>,
) -> Result<(StagedTx<A, S>, Span), PollOutcome> {
    let task = match associations.next_task() {
        Scheduled::Now(task) => task,
        Scheduled::NotBefore(time) => return Err(PollOutcome::Wait(Some(time))),
        Scheduled::None => return Err(PollOutcome::Wait(None)),
    };
    let id = task.details.get_id();
    let span = info_span!("task", "type" = ?id, "dest" = task.dest.link.raw_value());
    match span.in_scope(|| StagedTx::first(task, associations)) {
        Some(staged) => Ok((staged, span)),
        None => Err(due(stack, associations)),
    }
}

/// What a poll returns when it leaves the phase idle with more to do once the master is given
/// the time again: a wait that ends at the time the master was entered at. A phase that had a
/// transmission staged didn't have `stack` process the frames read so far, and a read may be
/// lent only once none remain, so they go first here
fn due<A: MasterApplication, S: Completions>(
    stack: &mut Stack,
    associations: &AssociationMap<A, S>,
) -> PollOutcome {
    let now = associations.now().monotonic;
    PollOutcome::received(stack).unwrap_or(PollOutcome::Wait(Some(now)))
}

/// What the phase holds: no task, or a task's state with the task's span
enum State<A: MasterApplication, S: Completions> {
    /// No task: the next poll runs the scheduler
    Idle,
    /// A command that expects no response was written, which completed it: the next poll waits
    /// until the time it's polled at, and the one after runs the scheduler. An I/O loop takes
    /// what its application asks for where it waits, so it does between two such commands
    Sent,
    /// A task waiting for a response
    Waiting(Waiting<A, S>, Span),
    /// A transmission not yet formatted: a task's, the confirm of the response that ended a task,
    /// or one of an unsolicited response that arrived while no task was in progress, whose span
    /// is none
    Staged(StagedTx<A, S>, Span),
    /// A transmission formatted into the transmit buffer, whose frames are being written
    Sending(Sending<A, S>, Span),
}

impl<A: MasterApplication, S: Completions> State<A, S> {
    /// The state, with no span if it holds no task
    fn without_task_span(self) -> Self {
        let keep = |has_task: bool, span: Span| if has_task { span } else { Span::none() };
        match self {
            Self::Idle => Self::Idle,
            Self::Sent => Self::Sent,
            Self::Waiting(waiting, span) => {
                let span = keep(waiting.has_task(), span);
                Self::Waiting(waiting, span)
            }
            Self::Staged(staged, span) => {
                let span = keep(staged.has_task(), span);
                Self::Staged(staged, span)
            }
            Self::Sending(sending, span) => {
                let span = keep(sending.tx.has_task(), span);
                Self::Sending(sending, span)
            }
        }
    }
}

/// What a transition of a task, or of input while no task is in progress, leads to
enum Next<A: MasterApplication, S: Completions> {
    /// no task: none was in progress, or the one that was ended
    Idle,
    /// no task: a command that expects no response was written
    Sent,
    Waiting(Waiting<A, S>),
    Staged(StagedTx<A, S>),
}

impl<A: MasterApplication, S: Completions> Next<A, S> {
    /// The phase's state, with `span`, the span of the task that led here, which is dropped once
    /// the task ended and nothing of it is left to write
    fn with(self, span: Span) -> State<A, S> {
        match self {
            Self::Idle => State::Idle,
            Self::Sent => State::Sent,
            Self::Waiting(waiting) => State::Waiting(waiting, span),
            Self::Staged(staged) => State::Staged(staged, span),
        }
    }

    /// Transmit `confirm` to `to` if there is one, then continue with `then`: a task's, to its
    /// outstation, or an unsolicited response's, to where the response came from, after which
    /// `then` is for whatever the master was doing
    ///
    /// The confirm goes out before anything else the master sends, within the session and while
    /// the association lasts. One still unsent when the session ends, or when its association is
    /// removed, is dropped: after a reconnect, or once an association is added at the address
    /// again, the next request goes first, without it
    fn confirm_then(
        confirm: Option<ControlField>,
        to: FragmentAddr,
        then: Then<A, S>,
        associations: &mut AssociationMap<A, S>,
    ) -> Self {
        match confirm {
            Some(control) => Self::Staged(StagedTx::Confirm { to, control, then }),
            None => then.proceed(associations),
        }
    }
}

/// Process `input` while no task is in progress: an unsolicited response is processed, and
/// confirmed if it asks to be, while anything else is dropped
#[cfg_attr(feature = "blocking", maybe_async::must_be_sync)]
async fn on_idle_input<A: MasterApplication, S: Completions>(
    associations: &mut AssociationMap<A, S>,
    input: Input<'_>,
) -> Next<A, S> {
    let Input::Response(source, response) = input else {
        return Next::Idle;
    };
    if !response.header.function.is_unsolicited() {
        warn_unexpected(response);
        return Next::Idle;
    }
    let confirm = handle_unsolicited(associations, source, response).await;
    Next::confirm_then(confirm, source, Then::Idle, associations)
}

/// Stage a task's next request, or fail the task if its association is gone
fn request<A: MasterApplication, S: Completions>(
    task: Started<SolicitedTask<A, S>>,
    associations: &mut AssociationMap<A, S>,
) -> Option<StagedTx<A, S>> {
    match next_request(associations, task.meta.dest().link) {
        Ok((seq, timeout)) => Some(StagedTx::Request { task, seq, timeout }),
        Err(err) => {
            task.fail(associations, err);
            None
        }
    }
}

/// The sequence the next request to `dest` will have, with how long to wait for its response. The
/// association's counter advances only once the request is formatted (IEEE 1815-2012 4.3 rule 14:
/// each new request has the sequence after the last one sent), so a request that can't be
/// formatted, or that the session drops before formatting it, takes none
fn next_request<A: MasterApplication, S: Completions>(
    associations: &mut AssociationMap<A, S>,
    address: EndpointAddress,
) -> Result<(Sequence, Period), TaskErrorDetail> {
    let association = associations.get_mut(address)?;
    Ok((association.seq(), association.response_timeout()))
}

/// When a task stops waiting for a response
#[derive(Copy, Clone)]
struct Deadline {
    at: MonotonicTime,
    timeout: Period,
}

impl Deadline {
    /// The deadline for a response to what was just written
    fn after_write(timeout: Period, now: Now) -> Self {
        Self {
            at: timeout.deadline(now.monotonic),
            timeout,
        }
    }

    fn expired(self) -> TaskErrorDetail {
        warn!("no response within timeout: {}", self.timeout);
        TaskErrorDetail::ResponseTimeout
    }
}

/// A task with no transmission staged, waiting for a response until its deadline
enum Waiting<A: MasterApplication, S: Completions> {
    AwaitFirst {
        task: Started<SolicitedTask<A, S>>,
        seq: Sequence,
        deadline: Deadline,
    },
    Assembly {
        read: ReadProgress<A, S>,
        deadline: Deadline,
    },
    AwaitLinkStatus {
        check: LinkCheck<TaskSink<S>>,
        deadline: Deadline,
    },
    /// The association of a task that waited was removed, which failed the task: its request is
    /// still unanswered, so the master starts no request until the outstation at `link` answers, or
    /// the deadline the task had
    Unanswered {
        link: EndpointAddress,
        deadline: Deadline,
    },
}

#[cfg_attr(feature = "blocking", maybe_async::must_be_sync)]
impl<A: MasterApplication, S: Completions> Waiting<A, S> {
    fn deadline(&self) -> Deadline {
        match self {
            Self::AwaitFirst { deadline, .. }
            | Self::Assembly { deadline, .. }
            | Self::AwaitLinkStatus { deadline, .. }
            | Self::Unanswered { deadline, .. } => *deadline,
        }
    }

    /// The association of the task
    fn link(&self) -> EndpointAddress {
        match self {
            Self::AwaitFirst { task, .. } => task.meta.dest().link,
            Self::Assembly { read, .. } => read.read.meta.dest().link,
            Self::AwaitLinkStatus { check, .. } => check.dest.link,
            Self::Unanswered { link, .. } => *link,
        }
    }

    /// Whether a task waits, which it doesn't once its association was removed
    fn has_task(&self) -> bool {
        match self {
            Self::AwaitFirst { .. } | Self::Assembly { .. } | Self::AwaitLinkStatus { .. } => true,
            Self::Unanswered { .. } => false,
        }
    }

    /// Fail the task, if it's of the association with `address`, which was removed, and go on
    /// waiting for the answer to its request, which belongs to no one
    fn remove(self, address: EndpointAddress, associations: &mut AssociationMap<A, S>) -> Self {
        if self.link() != address {
            return self;
        }
        let deadline = self.deadline();
        self.fail(associations, TaskErrorDetail::NoSuchAssociation(address));
        Self::Unanswered {
            link: address,
            deadline,
        }
    }

    fn fail(self, associations: &mut AssociationMap<A, S>, err: TaskErrorDetail) {
        match self {
            Self::AwaitFirst { task, .. } => task.fail(associations, err),
            Self::Assembly { read, .. } => read.read.fail(associations, err),
            Self::AwaitLinkStatus { check, .. } => check.fail(err),
            Self::Unanswered { .. } => {}
        }
    }

    /// Process `response` from `source` for the task waiting. The first response is dispatched to
    /// its handler here, not through a function that only forwards it, whose future would hold the
    /// task and the response once more
    // an `async fn` would add 224 bytes to the future of `Input::handle`
    fn on_response<'a>(
        self,
        associations: &'a mut AssociationMap<A, S>,
        source: FragmentAddr,
        response: Response<'a>,
    ) -> impl Future<Output = Next<A, S>> + 'a {
        async move {
            match self {
                // A fragment without FIR can't begin the response, whatever its sequence: it's a
                // late continuation of an earlier one, such as a read its handler aborted. It's
                // discarded without a confirm, and the wait keeps its deadline (IEEE 1815-2012
                // Table 6-2 row 3). It's solicited: an unsolicited one without FIR is malformed
                // and never gets here
                waiting @ Self::AwaitFirst { .. } if !response.header.control.fir => {
                    warn!(
                        "ignoring a response fragment without FIR from {} with seq: {} while awaiting a response",
                        source.link,
                        response.header.control.seq.value()
                    );
                    Next::Waiting(waiting)
                }
                waiting if response.header.function.is_unsolicited() => {
                    let confirm = handle_unsolicited(associations, source, response).await;
                    Next::confirm_then(confirm, source, Then::Wait(waiting), associations)
                }
                // the first response to the task's request
                Self::AwaitFirst {
                    task: Started { task, meta },
                    seq,
                    deadline,
                } if is_response_to(meta.dest(), seq, source, response) => match task {
                    SolicitedTask::Read(read) => {
                        let read = ReadProgress::new(Started { task: read, meta }, seq, deadline);
                        read.on_fragment(associations, response).await
                    }
                    SolicitedTask::NonRead(task) => {
                        let task = Started { task, meta };
                        task.on_response(seq, associations, response).await
                    }
                },
                Self::Assembly { read, .. }
                    if is_response_to(read.read.meta.dest(), read.seq, source, response) =>
                {
                    match read.continued_by(associations, response) {
                        Some(read) => read.on_fragment(associations, response).await,
                        None => Next::Idle,
                    }
                }
                Self::Unanswered { link, .. } if source.link == link => Next::Idle,
                // a response isn't the reply a link status check waits for, whatever its source
                waiting @ Self::AwaitLinkStatus { .. } => {
                    warn!(
                        "ignoring a response from {} with seq: {} while awaiting a link status reply",
                        source.link,
                        response.header.control.seq.value()
                    );
                    Next::Waiting(waiting)
                }
                // a response from another source, or with another sequence, leaves the wait as it
                // was
                waiting => Next::Waiting(waiting),
            }
        }
    }

    fn on_link_message(self, msg: LinkLayerMessage) -> Next<A, S> {
        match self {
            Self::AwaitLinkStatus { check, .. }
                if msg.source == check.dest.link
                    && msg.message == LinkLayerMessageType::LinkStatusResponse =>
            {
                check.complete();
                Next::Idle
            }
            Self::Unanswered { link, .. }
                if msg.source == link
                    && msg.message == LinkLayerMessageType::LinkStatusResponse =>
            {
                Next::Idle
            }
            waiting => Next::Waiting(waiting),
        }
    }

    /// A malformed fragment from the awaited outstation fails the task. One from another source,
    /// or while idle or awaiting a link status reply, is dropped
    fn on_malformed(
        self,
        associations: &mut AssociationMap<A, S>,
        source: FragmentAddr,
    ) -> Next<A, S> {
        match self {
            Self::AwaitFirst { task, .. } if fails_task(source, task.meta.dest()) => {
                task.fail(associations, TaskErrorDetail::MalformedHeader);
                Next::Idle
            }
            Self::Assembly { read, .. } if fails_task(source, read.read.meta.dest()) => {
                read.read
                    .fail(associations, TaskErrorDetail::MalformedHeader);
                Next::Idle
            }
            Self::Unanswered { link, .. } if source.link == link => Next::Idle,
            waiting @ Self::AwaitLinkStatus { .. } => {
                warn!(
                    "ignoring a malformed fragment from {} while awaiting a link status reply",
                    source.link
                );
                Next::Waiting(waiting)
            }
            waiting => Next::Waiting(waiting),
        }
    }
}

/// A transmission formatted into the transmit buffer: its fragment, of `fragment_len` bytes, or a
/// link status request, which carries none, and how far its frames have got. It stays in the
/// phase while its frames are written, until [`Phase::written`] commits it after the last one.
struct Sending<A: MasterApplication, S: Completions> {
    tx: StagedTx<A, S>,
    fragment_len: Option<usize>,
    frames: Transmission,
}

impl<A: MasterApplication, S: Completions> Sending<A, S> {
    /// `tx`, whose fragment, if it has one, of `fragment_len` bytes, is formatted, before any of
    /// its frames is written
    fn new(tx: StagedTx<A, S>, fragment_len: Option<usize>) -> Self {
        Self {
            tx,
            fragment_len,
            frames: Transmission::START,
        }
    }

    /// What `stack` offers: the next frame from `source`, from the fragment `tx` holds
    fn next_frame(
        &mut self,
        tx: &Buffer,
        stack: &mut Stack,
        source: EndpointAddress,
    ) -> Result<Frame, LinkFault> {
        let destination = self.tx.destination();
        // every fragment the master sends starts with an application header, so none is empty,
        // which the formatter would send as a segment with no data
        let outbound = match self.fragment_len {
            Some(len) => Outbound::Fragment {
                destination,
                bytes: tx.get(len).ok_or(LogicError::Read)?,
            },
            None => Outbound::LinkStatusRequest { destination },
        };
        stack.offer(&mut self.frames, source, outbound)
    }
}

/// A transmission not yet formatted, and what follows once it's written
enum StagedTx<A: MasterApplication, S: Completions> {
    /// a request whose response the task waits for, for up to `timeout` after it's written
    Request {
        task: Started<SolicitedTask<A, S>>,
        seq: Sequence,
        timeout: Period,
    },
    /// a command that completes once it's written
    NoResponse {
        task: Started<CommandNoAckTask<TaskSink<S>>>,
        seq: Sequence,
    },
    /// a confirm to `to` of the response to the task that goes on after it, of the response that
    /// ended a task, or of an unsolicited response, which isn't the task's
    Confirm {
        to: FragmentAddr,
        control: ControlField,
        then: Then<A, S>,
    },
    /// a link status request, which carries no fragment, whose answer the check waits for, for up
    /// to `timeout` after it's written
    LinkStatus {
        check: LinkCheck<TaskSink<S>>,
        timeout: Period,
    },
}

impl<A: MasterApplication, S: Completions> StagedTx<A, S> {
    /// The first transmission of a task the scheduler returned. Returns nothing if the task failed
    /// to start, which was reported
    fn first(task: AssociationTask<A, S>, associations: &mut AssociationMap<A, S>) -> Option<Self> {
        let AssociationTask { dest, details } = task;
        match details {
            Task::Solicited(task) => Self::start_solicited(dest, task, associations),
            Task::TimeSync(task) => Self::start_time_sync(dest, task, associations),
            Task::NoResponse(task) => Self::start_no_response(dest, task, associations),
            Task::LinkStatus(done) => {
                Self::start_link_check(LinkCheck { done, dest }, associations)
            }
        }
    }

    fn start_solicited(
        dest: FragmentAddr,
        task: SolicitedTask<A, S>,
        associations: &mut AssociationMap<A, S>,
    ) -> Option<Self> {
        let (task_type, function) = task.identity();
        let meta = TaskMeta::start(dest, task_type, function, associations);
        request(Started { task, meta }, associations)
    }

    /// A time synchronization starts once it has the time its first request is based on. One that
    /// can't have it has failed
    fn start_time_sync(
        dest: FragmentAddr,
        task: PendingTimeSync<TimeSyncSink<S>>,
        associations: &mut AssociationMap<A, S>,
    ) -> Option<Self> {
        let now = associations.now();
        let association = match associations.get_mut(dest.link) {
            Ok(association) => association,
            Err(err) => {
                task.on_task_error(err.into());
                return None;
            }
        };
        let task = NonReadTask::TimeSync(association.start_time_sync(now, task)?);
        Self::start_solicited(dest, SolicitedTask::NonRead(task), associations)
    }

    /// A command that completes once it's written takes a sequence, and waits for no response
    fn start_no_response(
        dest: FragmentAddr,
        task: CommandNoAckTask<TaskSink<S>>,
        associations: &mut AssociationMap<A, S>,
    ) -> Option<Self> {
        let meta = TaskMeta::start(dest, TaskType::Command, task.function(), associations);
        let task = Started { task, meta };
        match next_request(associations, dest.link) {
            Ok((seq, _)) => Some(Self::NoResponse { task, seq }),
            Err(err) => {
                task.fail(associations, err);
                None
            }
        }
    }

    /// A link status request has no application sequence and no task notifications
    fn start_link_check(
        check: LinkCheck<TaskSink<S>>,
        associations: &mut AssociationMap<A, S>,
    ) -> Option<Self> {
        match associations.get_mut(check.dest.link) {
            Ok(association) => {
                info!("sending link status request (for {})", check.dest.link);
                let timeout = association.response_timeout();
                Some(Self::LinkStatus { check, timeout })
            }
            Err(err) => {
                check.fail(err.into());
                None
            }
        }
    }

    /// Format the transmission's fragment, if it has one, into `tx`. Returns nothing if it can't
    /// be formatted, which fails its task
    fn format(
        self,
        tx: &mut Buffer,
        associations: &mut AssociationMap<A, S>,
    ) -> Option<Sending<A, S>> {
        match self.serialize(tx) {
            Ok(fragment_len) => {
                self.take_sequence(associations);
                Some(Sending::new(self, fragment_len))
            }
            Err(err) => {
                self.fail_format(associations, err);
                None
            }
        }
    }

    /// Format the transmission's fragment into `tx`, returning its length, or none for a link
    /// status request
    fn serialize(&self, tx: &mut Buffer) -> Result<Option<usize>, TaskErrorDetail> {
        match self {
            Self::Request { task, seq, .. } => format(tx, *seq, &task.task).map(Some),
            Self::NoResponse { task, seq } => format(tx, *seq, &task.task).map(Some),
            Self::Confirm { control, .. } => format_confirm(tx, *control).map(Some),
            Self::LinkStatus { .. } => Ok(None),
        }
    }

    /// Advance the association's sequence past a request's, once the request is formatted: from
    /// then on its frames may reach the outstation, so the sequence isn't used again even if the
    /// session ends before they're all written. A confirm echoes the response's sequence and takes
    /// none, and a link status request has none
    fn take_sequence(&self, associations: &mut AssociationMap<A, S>) {
        match self {
            Self::Request { .. } | Self::NoResponse { .. } => {}
            Self::Confirm { .. } | Self::LinkStatus { .. } => return,
        }
        // a staged request is dropped with its association, so the association is there
        if let Ok(association) = associations.get_mut(self.destination().link) {
            association.advance_seq();
        }
    }

    /// Fail a transmission that can't be formatted. A read's request never will be, so a
    /// periodic poll that makes it is disabled
    fn fail_format(self, associations: &mut AssociationMap<A, S>, err: TaskErrorDetail) {
        match self {
            Self::Request {
                task:
                    Started {
                        task: SolicitedTask::Read(task),
                        meta,
                    },
                ..
            } => Started { task, meta }.fail_format(associations, err),
            tx => tx.settle(associations, err),
        }
    }

    /// Where the transmission goes
    fn destination(&self) -> FragmentAddr {
        match self {
            Self::Request { task, .. } => task.meta.dest(),
            Self::NoResponse { task, .. } => task.meta.dest(),
            Self::Confirm { to, .. } => *to,
            Self::LinkStatus { check, .. } => check.dest,
        }
    }

    /// Commit the transition once this transmission is written
    fn on_sent(self, associations: &mut AssociationMap<A, S>) -> Next<A, S> {
        match self {
            Self::Request { task, seq, timeout } => Next::Waiting(Waiting::AwaitFirst {
                task,
                seq,
                deadline: Deadline::after_write(timeout, associations.now()),
            }),
            Self::NoResponse { task, seq } => {
                task.complete(associations, seq);
                Next::Sent
            }
            Self::Confirm { then, .. } => then.proceed(associations),
            Self::LinkStatus { check, timeout } => Next::Waiting(Waiting::AwaitLinkStatus {
                check,
                deadline: Deadline::after_write(timeout, associations.now()),
            }),
        }
    }

    /// Settle the task of a transmission that won't be sent: a request's task fails with `err`, and
    /// a confirm's goes on as [`Then::settle`] says
    fn settle(self, associations: &mut AssociationMap<A, S>, err: TaskErrorDetail) {
        match self {
            Self::Request { task, .. } => task.fail(associations, err),
            Self::NoResponse { task, .. } => task.fail(associations, err),
            Self::Confirm { then, .. } => then.settle(associations, err),
            Self::LinkStatus { check, .. } => check.fail(err),
        }
    }

    /// Whether the transmission is still of the task whose span it has, which the confirm of an
    /// unsolicited response isn't once that task's association was removed
    fn has_task(&self) -> bool {
        match self {
            Self::Confirm {
                then: Then::Wait(waiting),
                ..
            } => waiting.has_task(),
            _ => true,
        }
    }

    /// Settle the transmission as the association with `address` is removed. One for another
    /// association is kept, though a confirm no longer goes on with a task of the removed one.
    /// One for it is dropped, settling its task as [`Then::settle`] does, and what follows goes on,
    /// which after the confirm of an unsolicited response is whatever the master was doing
    fn remove(
        self,
        address: EndpointAddress,
        associations: &mut AssociationMap<A, S>,
    ) -> Settled<A, S> {
        match self {
            Self::Confirm { to, control, then } => {
                let then = then.remove(address, associations);
                if to.link == address {
                    return Settled::Dropped(then.proceed(associations));
                }
                Settled::Kept(Self::Confirm { to, control, then })
            }
            tx @ (Self::Request { .. } | Self::NoResponse { .. } | Self::LinkStatus { .. }) => {
                if tx.destination().link != address {
                    return Settled::Kept(tx);
                }
                tx.settle(associations, TaskErrorDetail::NoSuchAssociation(address));
                Settled::Dropped(Next::Idle)
            }
        }
    }
}

/// A transmission as an association's removal leaves it
enum Settled<A: MasterApplication, S: Completions> {
    /// another association's, which goes on
    Kept(StagedTx<A, S>),
    /// dropped, and what follows instead
    Dropped(Next<A, S>),
}

/// Format a confirm with `control` into `tx`, returning its length
fn format_confirm(tx: &mut Buffer, control: ControlField) -> Result<usize, TaskErrorDetail> {
    let mut cursor = tx.write_cursor();
    start_request(control, FunctionCode::Confirm, &mut cursor)?;
    Ok(cursor.written().len())
}

/// Format a request with `seq` into `tx`, returning its length
fn format<T: RequestWriter>(
    tx: &mut Buffer,
    seq: Sequence,
    request: &T,
) -> Result<usize, TaskErrorDetail> {
    let mut cursor = tx.write_cursor();
    let mut writer = start_request(ControlField::request(seq), request.function(), &mut cursor)?;
    request.write(&mut writer)?;
    Ok(cursor.written().len())
}

/// What follows a confirm, or the response that needed none
enum Then<A: MasterApplication, S: Completions> {
    /// no task: none was in progress, or the response ended it
    Idle,
    /// an unsolicited confirm resumes the same state and deadline
    Wait(Waiting<A, S>),
    /// a non-final read fragment: the next fragment has the next sequence
    Assemble(ReadProgress<A, S>),
    /// the read's final fragment, or the one its handler aborted it on: the read ends
    FinishRead(ReadProgress<A, S>),
    /// a non-read task sends its next request
    Request(Started<NonReadTask<A, S>>),
}

#[cfg_attr(feature = "blocking", maybe_async::must_be_sync)]
impl<A: MasterApplication, S: Completions> Then<A, S> {
    /// Do what follows, ending a task that finished
    fn proceed(self, associations: &mut AssociationMap<A, S>) -> Next<A, S> {
        match self {
            Self::Idle => Next::Idle,
            Self::Wait(waiting) => Next::Waiting(waiting),
            Self::Assemble(read) => read.await_next(associations.now()),
            Self::FinishRead(read) => {
                read.finish(associations);
                Next::Idle
            }
            Self::Request(Started { task, meta }) => {
                let task = SolicitedTask::NonRead(task);
                request(Started { task, meta }, associations).map_or(Next::Idle, Next::Staged)
            }
        }
    }

    /// Settle the task it goes on with, as [`Self::settle`] does, if it's of the association with
    /// `address`, which was removed, leaving none
    fn remove(self, address: EndpointAddress, associations: &mut AssociationMap<A, S>) -> Self {
        let link = match self {
            Self::Idle => return self,
            Self::Wait(waiting) => return Self::Wait(waiting.remove(address, associations)),
            Self::Assemble(ref read) | Self::FinishRead(ref read) => read.read.meta.dest().link,
            Self::Request(ref task) => task.meta.dest().link,
        };
        if link != address {
            return self;
        }
        self.settle(associations, TaskErrorDetail::NoSuchAssociation(address));
        Self::Idle
    }

    /// Settle what goes on after a confirm that won't be sent, because the session ended or the
    /// association was removed, and is dropped: a task that would go on fails with `err`, while a
    /// read the confirmed fragment finished, or its handler aborted on it, keeps its outcome
    fn settle(self, associations: &mut AssociationMap<A, S>, err: TaskErrorDetail) {
        match self {
            Self::Wait(waiting) => waiting.fail(associations, err),
            Self::Assemble(read) => read.read.fail(associations, err),
            Self::Request(task) => task.fail(associations, err),
            Self::FinishRead(read) => read.finish(associations),
            Self::Idle => {}
        }
    }
}

/// A read and what its fragments delivered so far, expecting a fragment with `seq`
struct ReadProgress<A: MasterApplication, S: Completions> {
    read: Started<ReadTask<A, S>>,
    outcome: ReadOutcome,
    seq: Sequence,
    /// how long to wait for each fragment, the association's response timeout
    timeout: Period,
}

#[cfg_attr(feature = "blocking", maybe_async::must_be_sync)]
impl<A: MasterApplication, S: Completions> ReadProgress<A, S> {
    /// A read whose first response, with `seq`, arrived before `deadline`, whose timeout each
    /// further fragment has
    fn new(read: Started<ReadTask<A, S>>, seq: Sequence, deadline: Deadline) -> Self {
        Self {
            read,
            outcome: ReadOutcome::default(),
            seq,
            timeout: deadline.timeout,
        }
    }

    /// End the read with the outcome of the fragments it got
    fn finish(self, associations: &mut AssociationMap<A, S>) {
        self.read.complete(associations, &self.outcome, self.seq);
    }

    /// The read, unless `response`, a fragment that continues it, has FIR, which fails it
    fn continued_by(
        self,
        associations: &mut AssociationMap<A, S>,
        response: Response<'_>,
    ) -> Option<Self> {
        if response.header.control.fir {
            self.read.fail(associations, TaskErrorDetail::UnexpectedFir);
            return None;
        }
        Some(self)
    }

    /// Process a fragment with the expected sequence and the FIR it should have
    // an `async fn` would add 64 bytes to the future of `Input::handle`
    fn on_fragment<'a>(
        mut self,
        associations: &'a mut AssociationMap<A, S>,
        response: Response<'a>,
    ) -> impl Future<Output = Next<A, S>> + 'a {
        async move {
            if let Err(err) = self.process(associations, response).await {
                self.read.fail(associations, err);
                return Next::Idle;
            }
            self.after_fragment(associations, response)
        }
    }

    /// Confirm the fragment just processed if it asks to be, then end the read or go on with it
    fn after_fragment(
        self,
        associations: &mut AssociationMap<A, S>,
        response: Response<'_>,
    ) -> Next<A, S> {
        let control = response.header.control;
        let confirm = control.con.then(|| ControlField::request(self.seq));
        let dest = self.read.meta.dest();
        // a fragment the handler aborted the read on is confirmed like the final one
        let then = if control.fin || self.outcome.is_aborted() {
            Then::FinishRead(self)
        } else {
            Then::Assemble(self)
        };
        Next::confirm_then(confirm, dest, then, associations)
    }

    async fn process(
        &mut self,
        associations: &mut AssociationMap<A, S>,
        response: Response<'_>,
    ) -> Result<(), TaskErrorDetail> {
        let control = response.header.control;
        if !control.fin && !control.con {
            return Err(TaskErrorDetail::NonFinWithoutCon);
        }

        // a response with IIN2 errors is still processed, and the errors decide the outcome at the
        // end
        let association = associations.get_mut(self.read.meta.dest().link)?;
        association.process_iin(response.header.iin);
        let objects = ProcessableResponse::new(response.objects).inspect_err(|err| {
            warn!("discarding response: {err}");
        })?;
        let (delivered, action) = association
            .deliver_read_response(&mut self.read.task, response.header, objects)
            .await;
        self.outcome.add(response.header.iin, delivered, action);
        Ok(())
    }

    /// Wait for the next fragment, with the next sequence. The fragment isn't a request, so the
    /// association's request sequence stays as it is: the next request follows this one's
    /// (IEEE 1815-2012 4.3 rule 14).
    fn await_next(mut self, now: Now) -> Next<A, S> {
        self.seq.increment();
        let deadline = Deadline::after_write(self.timeout, now);
        Next::Waiting(Waiting::Assembly {
            read: self,
            deadline,
        })
    }
}

#[cfg_attr(feature = "blocking", maybe_async::must_be_sync)]
impl<A: MasterApplication, S: Completions> Started<NonReadTask<A, S>> {
    /// Handle the response to the task's request with sequence `seq`
    // an `async fn` would add 200 bytes to the future of `Input::handle`
    fn on_response<'a>(
        self,
        seq: Sequence,
        associations: &'a mut AssociationMap<A, S>,
        response: Response<'a>,
    ) -> impl Future<Output = Next<A, S>> + 'a {
        async move {
            // the response has FIR, since a fragment without it doesn't answer a request
            if !response.header.control.fin {
                self.fail(associations, TaskErrorDetail::MultiFragmentResponse);
                return Next::Idle;
            }

            let now = associations.now();
            let association = match associations.get_mut(self.meta.dest().link) {
                Ok(association) => association,
                Err(err) => {
                    self.fail(associations, err.into());
                    return Next::Idle;
                }
            };

            let iin = response.header.iin;
            association.process_iin(iin);
            // dispatched here, where the time sync's clock reading isn't held across the callbacks
            // the other tasks await. A response with IIN2 bits that reject the request fails the
            // task
            use NonReadTask as T;
            let result = match self.task {
                task if iin.has_bad_request_error() => {
                    let err = TaskErrorDetail::RejectedByIin2(iin);
                    association.fail_non_read(task, err);
                    Err(err)
                }
                T::Auto(task) => {
                    // an automatic task takes one request
                    let result = task.check_response(response);
                    association.complete_auto_task(task, result);
                    result.map(|()| None)
                }
                T::TimeSync(task) => association.respond_time_sync(now, task, response),
                T::FileRead(mut task) => {
                    let step = task.on_response(response).await;
                    proceed(task, step, T::FileRead)
                }
                T::Command(mut task) => {
                    let step = task.step(response);
                    proceed(task, step, T::Command)
                }
                T::Restart(task) => task.respond(response),
                T::EmptyResponseTask(task) => task.respond(response),
                T::GetFileInfo(task) => task.respond(response),
                T::OpenFile(task) => task.respond(response),
                T::CloseFile(task) => task.respond(response),
                T::WriteFileBlock(task) => task.respond(response),
                T::AuthFile(task) => task.respond(response),
            };

            after_response(self.meta, seq, associations, response, result)
        }
    }
}

/// Go on with a non-read task after its response, or report how it ended, and confirm the
/// response if it asks to be
fn after_response<A: MasterApplication, S: Completions>(
    meta: TaskMeta,
    seq: Sequence,
    associations: &mut AssociationMap<A, S>,
    response: Response<'_>,
    result: Responded<A, S>,
) -> Next<A, S> {
    // a task that ends is reported here, not once the response's confirm is written, so it keeps
    // its outcome if the confirm never is
    let then = match result {
        Ok(Some(task)) => Then::Request(Started { task, meta }),
        ended => {
            meta.notify_end(associations, ended.map(|_| seq));
            Then::Idle
        }
    };
    let confirm = (response.header.control.con && response.objects.is_ok())
        .then(|| ControlField::request(seq));
    Next::confirm_then(confirm, meta.dest(), then, associations)
}

/// Process an unsolicited response, returning the confirm to send if it needs one, which goes to
/// the response's `source`: that may not be where the association that accepted it sends its
/// requests
#[cfg_attr(feature = "blocking", maybe_async::must_be_sync)]
async fn handle_unsolicited<A: MasterApplication, S: Completions>(
    associations: &mut AssociationMap<A, S>,
    source: FragmentAddr,
    response: Response<'_>,
) -> Option<ControlField> {
    let Ok(association) = associations.get_mut(source.link) else {
        warn!(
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

fn warn_unexpected(response: Response<'_>) {
    warn!(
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
        debug!(
            "Received response from {} while expecting response from {}",
            source.link, dest.link
        );
        return false;
    }

    if response.header.control.seq != seq {
        warn!(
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
    debug!(
        "ignoring malformed fragment from {} while expecting response from {}",
        source.link, destination.link
    );
    false
}

/// Credit link activity to the source of a fragment or link-layer message. A fragment that isn't a
/// valid response isn't credited
fn credit_link_activity<A: MasterApplication, S: Completions>(
    associations: &mut AssociationMap<A, S>,
    input: &Input<'_>,
) {
    let source = match input {
        Input::Response(source, _) => source.link,
        Input::LinkLayerMessage(msg) => msg.source,
        Input::Malformed(_) => return,
    };
    let now = associations.now();
    if let Ok(association) = associations.get_mut(source) {
        association.on_link_activity(now);
    }
}

/// What the master's application layer receives: a response, a link-layer message, or a fragment
/// that isn't a valid response, which keeps its source so it can fail the task awaiting it
enum Input<'a> {
    Response(FragmentAddr, Response<'a>),
    LinkLayerMessage(LinkLayerMessage),
    Malformed(FragmentAddr),
}

impl<'a> Input<'a> {
    /// The input `fragment` is, parsed with `options` and logged at `level`
    fn parse(fragment: Fragment<'a>, options: ParseOptions, level: AppDecodeLevel) -> Self {
        let source = fragment.source();
        let Ok(parsed) = parse_fragment(options, level, fragment.data) else {
            return Self::Malformed(source);
        };
        match parsed.to_response() {
            Ok(response) => Self::Response(source, response),
            Err(err) => {
                warn!("discarding fragment from {}: {err}", source.link);
                Self::Malformed(source)
            }
        }
    }
}

#[cfg(all(test, dnp3_no_panic, not(any(feature = "tracing", feature = "log"))))]
mod no_panic_steps {
    //! The functions `Input::handle` calls between the application's callbacks, for the no-panic
    //! check
    //!
    //! The check can't cover `handle` as a whole: every `async fn` checks that it isn't polled again
    //! once it's done. So [`Phase::run_steps`] takes the input as `handle` does, in whatever state
    //! the session is, and calls the plain functions that process it. Code written directly in the
    //! async functions isn't covered, so logic that deserves the check goes in a function that this
    //! calls too.

    use core::hint::black_box;

    use super::*;
    use crate::master::ReadAction;
    use crate::master::association::Unsolicited;
    use crate::master::extract::Delivered;
    use crate::master::tasks::NonReadTask as T;

    impl<A: MasterApplication, S: Completions> Phase<A, S> {
        pub(in crate::master::session) fn run_steps(
            &mut self,
            associations: &mut AssociationMap<A, S>,
            receiver: &mut Receiver,
            options: ParseOptions,
        ) {
            let level = AppDecodeLevel::Nothing;
            let Some(input) = take_input(associations, receiver, options, level) else {
                return;
            };
            let Some((waiting, span)) = self.take_waiting() else {
                if let Input::Response(source, response) = input {
                    self.state =
                        unsolicited(associations, source, response, Then::Idle).with(Span::none());
                }
                return;
            };
            let next = match input {
                Input::Response(source, response) => {
                    respond(waiting, associations, source, response)
                }
                Input::LinkLayerMessage(msg) => waiting.on_link_message(msg),
                Input::Malformed(source) => waiting.on_malformed(associations, source),
            };
            self.state = next.with(span);
        }
    }

    fn unsolicited<A: MasterApplication, S: Completions>(
        associations: &mut AssociationMap<A, S>,
        source: FragmentAddr,
        response: Response<'_>,
        then: Then<A, S>,
    ) -> Next<A, S> {
        let mut valid = false;
        if let Ok(association) = associations.get_mut(source.link) {
            association.process_iin(response.header.iin);
            valid = !matches!(
                association.accept_unsolicited(&response),
                Unsolicited::Ignored
            );
        }
        let control = response.header.control;
        let confirm = (valid && control.con).then(|| ControlField::unsolicited(control.seq));
        Next::confirm_then(confirm, source, then, associations)
    }

    fn respond<A: MasterApplication, S: Completions>(
        waiting: Waiting<A, S>,
        associations: &mut AssociationMap<A, S>,
        source: FragmentAddr,
        response: Response<'_>,
    ) -> Next<A, S> {
        if response.header.function.is_unsolicited() {
            return unsolicited(associations, source, response, Then::Wait(waiting));
        }
        match waiting {
            Waiting::AwaitFirst {
                task: Started { task, meta },
                seq,
                deadline,
            } if is_response_to(meta.dest(), seq, source, response) => match task {
                SolicitedTask::Read(task) => {
                    let read = ReadProgress::new(Started { task, meta }, seq, deadline);
                    fragment(read, associations, response)
                }
                SolicitedTask::NonRead(task) => {
                    non_read(Started { task, meta }, seq, associations, response)
                }
            },
            Waiting::Assembly { read, .. }
                if is_response_to(read.read.meta.dest(), read.seq, source, response) =>
            {
                match read.continued_by(associations, response) {
                    Some(read) => fragment(read, associations, response),
                    None => Next::Idle,
                }
            }
            waiting => Next::Waiting(waiting),
        }
    }

    /// Process a fragment of a read, without delivering its measurements
    fn fragment<A: MasterApplication, S: Completions>(
        mut read: ReadProgress<A, S>,
        associations: &mut AssociationMap<A, S>,
        response: Response<'_>,
    ) -> Next<A, S> {
        let dest = read.read.meta.dest();
        if let Ok(association) = associations.get_mut(dest.link) {
            association.process_iin(response.header.iin);
        }
        if let Err(err) = ProcessableResponse::new(response.objects) {
            read.read.fail(associations, err.into());
            return Next::Idle;
        }
        let action = if black_box(false) {
            ReadAction::Abort
        } else {
            ReadAction::Continue
        };
        let delivered = Delivered {
            values: black_box(false),
            events: black_box(false),
        };
        read.outcome.add(response.header.iin, delivered, action);
        read.after_fragment(associations, response)
    }

    fn non_read<A: MasterApplication, S: Completions>(
        started: Started<NonReadTask<A, S>>,
        seq: Sequence,
        associations: &mut AssociationMap<A, S>,
        response: Response<'_>,
    ) -> Next<A, S> {
        let Started { task, meta } = started;
        let now = associations.now();
        let association = match associations.get_mut(meta.dest().link) {
            Ok(association) => association,
            Err(err) => {
                Started { task, meta }.fail(associations, err.into());
                return Next::Idle;
            }
        };
        let iin = response.header.iin;
        association.process_iin(iin);
        let result = match task {
            task if iin.has_bad_request_error() => {
                let err = TaskErrorDetail::RejectedByIin2(iin);
                association.fail_non_read(task, err);
                Err(err)
            }
            T::Auto(task) => {
                let result = task.check_response(response);
                association.complete_auto_task(task, result);
                result.map(|()| None)
            }
            T::TimeSync(task) => association.respond_time_sync(now, task, response),
            T::Command(mut task) => {
                let step = task.step(response);
                proceed(task, step, T::Command)
            }
            T::FileRead(mut task) => {
                let step = task.run_steps(response);
                proceed(task, step, T::FileRead)
            }
            T::Restart(task) => task.respond(response),
            T::EmptyResponseTask(task) => task.respond(response),
            // the information about a file allocates its name
            task @ T::GetFileInfo(_) => {
                association.fail_non_read(task, TaskErrorDetail::UnexpectedResponseHeaders);
                Err(TaskErrorDetail::UnexpectedResponseHeaders)
            }
            T::OpenFile(task) => task.respond(response),
            T::CloseFile(task) => task.respond(response),
            T::WriteFileBlock(task) => task.respond(response),
            T::AuthFile(task) => task.respond(response),
        };
        after_response(meta, seq, associations, response, result)
    }
}

#[cfg(test)]
mod test_access {
    use super::*;

    impl<A: MasterApplication, S: Completions> Phase<A, S> {
        /// The length of the fragment the transmission being sent carries, or none for a link
        /// status request, and how far its frames have got, if one is being sent
        pub(crate) fn transmission(&self) -> Option<(Option<usize>, Transmission)> {
            match &self.state {
                State::Sending(sending, _) => Some((sending.fragment_len, sending.frames)),
                State::Idle | State::Sent | State::Waiting(..) | State::Staged(..) => None,
            }
        }
    }
}
