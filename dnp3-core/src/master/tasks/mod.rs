// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use core::future::Future;

use crate::app::format::write::HeaderWriter;
use crate::app::parse::parser::Response;
use crate::app::FunctionCode;
use crate::app::ResponseHeader;
use crate::master::association::Association;
use crate::master::completion::{Complete, Completions};
use crate::master::error::{
    CommandError, CommandErrorDetail, TaskError, TaskErrorDetail, TimeSyncError,
    TimeSyncErrorDetail,
};
use crate::master::extract::{extract_measurements, Delivered, ProcessableResponse};
use crate::master::file::{FileError, FileErrorDetail};
use crate::master::poll::{ActivePoll, PollRun};
use crate::master::request::{Classes, EventClasses};
use crate::master::tasks::auto::AutoTask;
use crate::master::tasks::command::CommandTask;
use crate::master::tasks::command_no_ack::CommandNoAckTask;
use crate::master::tasks::read::SingleReadTask;
use crate::master::tasks::restart::RestartType;
use crate::master::tasks::time::{FailedStart, PendingTimeSync, TimeSyncSink, TimeSyncTask};
use crate::master::{MasterApplication, ReadType, TaskType};

use crate::master::association::AssociationId;
use crate::master::tasks::deadbands::DeadBandsRequest;
use crate::master::tasks::empty_response::EmptyResponseRequest;
use crate::master::tasks::file::authenticate::AuthFileRequest;
use crate::master::tasks::file::close::CloseFileRequest;
use crate::master::tasks::file::directory::DirectoryResult;
use crate::master::tasks::file::get_info::GetFileInfoRequest;
use crate::master::tasks::file::open::OpenFileRequest;
use crate::master::tasks::file::read::FileReadTask;
use crate::master::tasks::file::write_block::WriteBlockRequest;
use crate::transport::FragmentAddr;
use crate::util::clock::Now;

pub(crate) mod auto;
pub(crate) mod command;
pub(crate) mod command_no_ack;
pub(crate) mod deadbands;
pub(crate) mod empty_response;

pub(crate) mod file;
pub(crate) mod read;
pub(crate) mod restart;
pub(crate) mod time;

/// The sink of the family `S` for the result of a task that reports only how it ended
pub(crate) type TaskSink<S> = <S as Completions>::Sink<Result<(), TaskError>>;

/// Queued task requiring I/O
pub(crate) struct AssociationTask<A: MasterApplication, S: Completions> {
    /// Destination addresses for tasks
    pub(crate) dest: FragmentAddr,
    /// the association, as it was registered when the task started
    pub(crate) id: AssociationId,
    /// Actual task to perform
    pub(crate) details: Task<A, S>,
}

impl<A: MasterApplication, S: Completions> AssociationTask<A, S> {
    pub(crate) fn new(dest: FragmentAddr, id: AssociationId, details: Task<A, S>) -> Self {
        Self { dest, id, details }
    }
}

/// A task whose requests the outstation answers with solicited responses
pub(crate) enum SolicitedTask<A: MasterApplication, S: Completions> {
    /// Reads require handling for multi-fragmented responses
    Read(ReadTask<A, S>),
    /// NonRead tasks always require FIR/FIN == 1, but might require multiple read/response cycles, e.g. SBO
    NonRead(NonReadTask<A, S>),
}

pub(crate) enum Task<A: MasterApplication, S: Completions> {
    /// An application layer task the outstation answers
    Solicited(SolicitedTask<A, S>),
    /// A command the outstation never responds to, complete once it is sent
    NoResponse(CommandNoAckTask<TaskSink<S>>),
    /// Send link status request, for a user waiting for its answer, or as a keep-alive
    LinkStatus(Option<TaskSink<S>>),
}

/// A task waiting for the scheduler to start it
pub(crate) enum QueuedTask<A: MasterApplication, S: Completions> {
    /// Ready to send as is
    Ready(Task<A, S>),
    /// Captures the time its first request is based on when it starts
    TimeSync(PendingTimeSync<TimeSyncSink<S>>),
}

impl<A: MasterApplication, S: Completions> From<Task<A, S>> for QueuedTask<A, S> {
    fn from(task: Task<A, S>) -> Self {
        Self::Ready(task)
    }
}

impl<A: MasterApplication, S: Completions> From<PendingTimeSync<TimeSyncSink<S>>>
    for QueuedTask<A, S>
{
    fn from(task: PendingTimeSync<TimeSyncSink<S>>) -> Self {
        Self::TimeSync(task)
    }
}

impl<A: MasterApplication, S: Completions> QueuedTask<A, S> {
    /// Fail a task that never ran, reporting to its requester
    pub(crate) fn on_task_error(self, err: TaskErrorDetail) {
        match self {
            Self::Ready(task) => task.on_task_error(err),
            Self::TimeSync(task) => task.on_task_error(err),
        }
    }
}

#[derive(Copy, Clone, PartialEq, Debug)]
pub(crate) enum TaskId {
    LinkStatus,
    Function(FunctionCode),
}

impl<A: MasterApplication, S: Completions> SolicitedTask<A, S> {
    /// The task's type and the function of its current request
    pub(crate) fn identity(&self) -> (TaskType, FunctionCode) {
        match self {
            SolicitedTask::Read(t) => (t.as_task_type(), FunctionCode::Read),
            SolicitedTask::NonRead(t) => t.identity(),
        }
    }

    /// Fail the task, reporting to its requester
    pub(crate) fn on_task_error(self, err: TaskErrorDetail) {
        match self {
            Self::NonRead(task) => task.on_task_error(err),
            Self::Read(task) => task.on_task_error(err),
        }
    }
}

impl<A: MasterApplication, S: Completions> Task<A, S> {
    /// Fail the task, reporting to its requester
    pub(crate) fn on_task_error(self, err: TaskErrorDetail) {
        match self {
            Self::Solicited(task) => task.on_task_error(err),
            Self::NoResponse(task) => task.on_task_error(err),
            Self::LinkStatus(Some(done)) => done.complete(Err(err.into())),
            Self::LinkStatus(None) => {}
        }
    }

    pub(crate) fn get_id(&self) -> TaskId {
        match self {
            Task::LinkStatus(_) => TaskId::LinkStatus,
            Task::Solicited(task) => TaskId::Function(task.identity().1),
            Task::NoResponse(task) => TaskId::Function(task.function()),
        }
    }
}

pub(crate) trait RequestWriter {
    fn function(&self) -> FunctionCode;
    fn write(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorDetail>;
}

pub(crate) enum ReadTask<A: MasterApplication, S: Completions> {
    /// Periodic polls that are configured when creating associations
    PeriodicPoll(ActivePoll),
    /// Integrity poll that occurs during startup, or after outstation restarts
    StartupIntegrity(Classes),
    /// Event scan when IIN bit is detected
    EventScan(EventClasses),
    /// One-time read request
    SingleRead(SingleReadTask<A::RequestReader, TaskSink<S>>),
}

/// How a failed read task is logged
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum ReadFailureLog {
    /// Log a warning that names the cause
    Warn(TaskErrorDetail),
    /// Log nothing
    Nothing,
}

/// What a task does after it handles a response
pub(crate) enum Step<T> {
    /// send the next request
    Next,
    /// the task is complete
    Done(T),
}

/// A task for a requester that sends requests and handles their responses until it's done
///
/// The task never reports its own outcome: the session passes it to [`ResponseTask::complete`]
/// exactly once, whether the task succeeds, its response is bad, or it fails some other way.
/// The automatic tasks and time synchronization aren't response tasks: the association runs them,
/// since their outcome updates its schedule.
pub(crate) trait ResponseTask: Sized {
    /// What the task produces when it succeeds
    type Output;
    /// Why the task failed, as its requester sees it
    type Error: RequestError;

    fn function(&self) -> FunctionCode;

    fn task_type(&self) -> TaskType;

    fn write(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorDetail>;

    /// Handle the response to the last request
    fn on_response(
        &mut self,
        response: Response<'_>,
    ) -> impl Future<Output = Result<Step<Self::Output>, Self::Error>>;

    /// Report the outcome to whoever is waiting for it
    fn complete(self, result: Result<Self::Output, Self::Error>);
}

/// Why a task failed, as its requester sees it
pub(crate) trait RequestError: Copy + From<TaskErrorDetail> {
    /// Public opaque error returned to the caller
    type Public: From<Self> + 'static;

    /// The error the session and the association see when the task fails
    fn task_error(self) -> TaskErrorDetail;
}

impl RequestError for TaskErrorDetail {
    type Public = TaskError;

    fn task_error(self) -> TaskErrorDetail {
        self
    }
}

impl RequestError for CommandErrorDetail {
    type Public = CommandError;

    fn task_error(self) -> TaskErrorDetail {
        match self {
            CommandErrorDetail::Task(err) => err,
            CommandErrorDetail::Response(_) => TaskErrorDetail::UnexpectedResponseHeaders,
        }
    }
}

impl RequestError for TimeSyncErrorDetail {
    type Public = TimeSyncError;

    fn task_error(self) -> TaskErrorDetail {
        match self {
            TimeSyncErrorDetail::Task(err) => err,
            TimeSyncErrorDetail::ClockRollback
            | TimeSyncErrorDetail::BadOutstationTimeDelay(_)
            | TimeSyncErrorDetail::Overflow
            | TimeSyncErrorDetail::StillNeedsTime => TaskErrorDetail::UnexpectedResponseHeaders,
        }
    }
}

impl RequestError for FileErrorDetail {
    type Public = FileError;

    fn task_error(self) -> TaskErrorDetail {
        match self {
            FileErrorDetail::Task(err) => err,
            FileErrorDetail::BadStatus(_)
            | FileErrorDetail::WrongHandle
            | FileErrorDetail::NoPermission
            | FileErrorDetail::BadBlockNum
            | FileErrorDetail::AbortByUser
            | FileErrorDetail::MaxLengthExceeded => TaskErrorDetail::UnexpectedResponseHeaders,
        }
    }
}

/// Handle a response, returning the task if it has another request to send, or its outcome
pub(crate) async fn respond<A, S, T, N, D>(
    mut task: T,
    response: Response<'_>,
    next: N,
    done: D,
) -> NonReadStep<A, S>
where
    A: MasterApplication,
    S: Completions,
    T: ResponseTask,
    N: FnOnce(T) -> NonReadTask<A, S>,
    D: FnOnce(Done<T>) -> NonReadDone<A, S>,
{
    let result = match task.on_response(response).await {
        Ok(Step::Next) => return NonReadStep::Next(next(task)),
        Ok(Step::Done(output)) => Ok(output),
        Err(err) => Err(err),
    };
    NonReadStep::Done(done(Done { task, result }))
}

fn fail<T: ResponseTask>(task: T, err: TaskErrorDetail) {
    task.complete(Err(err.into()))
}

/// A response task and its outcome, reported to its requester when it completes, after the
/// response's confirm if it needs one
pub(crate) struct Done<T: ResponseTask> {
    task: T,
    result: Result<T::Output, T::Error>,
}

impl<T: ResponseTask> Done<T> {
    /// Report the outcome to the requester, returning it as the session sees it
    fn complete(self) -> Result<(), TaskErrorDetail> {
        let result = match &self.result {
            Ok(_) => Ok(()),
            Err(err) => Err(err.task_error()),
        };
        self.task.complete(self.result);
        result
    }
}

/// What a non-read task does after it handles a response
pub(crate) enum NonReadStep<A: MasterApplication, S: Completions> {
    /// send the task's next request
    Next(NonReadTask<A, S>),
    /// the task is done, and completes with this outcome
    Done(NonReadDone<A, S>),
}

/// A non-read task that is done, holding its outcome until it completes
pub(crate) enum NonReadDone<A: MasterApplication, S: Completions> {
    Auto(AutoTask, Result<(), TaskErrorDetail>),
    Command(Done<CommandTask<S::Sink<Result<(), CommandError>>>>),
    TimeSync(
        TimeSyncTask<TimeSyncSink<S>>,
        Result<(), TimeSyncErrorDetail>,
    ),
    Restart(Done<OneShotTask<RestartType, S>>),
    DeadBands(Done<OneShotTask<DeadBandsRequest, S>>),
    EmptyResponseTask(Done<OneShotTask<EmptyResponseRequest, S>>),
    FileRead(Done<FileReadTask<A::FileReader, S::Sink<DirectoryResult>>>),
    AuthFile(Done<OneShotTask<AuthFileRequest, S>>),
    OpenFile(Done<OneShotTask<OpenFileRequest, S>>),
    CloseFile(Done<OneShotTask<CloseFileRequest, S>>),
    WriteFileBlock(Done<OneShotTask<WriteBlockRequest, S>>),
    GetFileInfo(Done<OneShotTask<GetFileInfoRequest, S>>),
    /// failed before or instead of handling a response, such as a rejection by IIN2
    Failed(NonReadTask<A, S>, TaskErrorDetail),
}

impl<A: MasterApplication, S: Completions> NonReadDone<A, S> {
    /// The task, without its outcome
    pub(crate) fn into_task(self) -> NonReadTask<A, S> {
        match self {
            Self::Auto(task, _) => NonReadTask::Auto(task),
            Self::Command(done) => NonReadTask::Command(done.task),
            Self::TimeSync(task, _) => NonReadTask::TimeSync(task),
            Self::Restart(done) => NonReadTask::Restart(done.task),
            Self::DeadBands(done) => NonReadTask::DeadBands(done.task),
            Self::EmptyResponseTask(done) => NonReadTask::EmptyResponseTask(done.task),
            Self::FileRead(done) => NonReadTask::FileRead(done.task),
            Self::AuthFile(done) => NonReadTask::AuthFile(done.task),
            Self::OpenFile(done) => NonReadTask::OpenFile(done.task),
            Self::CloseFile(done) => NonReadTask::CloseFile(done.task),
            Self::WriteFileBlock(done) => NonReadTask::WriteFileBlock(done.task),
            Self::GetFileInfo(done) => NonReadTask::GetFileInfo(done.task),
            Self::Failed(task, _) => task,
        }
    }
}

/// A request that one response answers
pub(crate) trait OneShotRequest: Sized {
    type Output: 'static;
    type Error: RequestError;

    fn function(&self) -> FunctionCode;

    fn task_type(&self) -> TaskType;

    fn write(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorDetail>;

    fn parse(&self, response: Response<'_>) -> Result<Self::Output, Self::Error>;

    fn wrap<A: MasterApplication, S: Completions>(task: OneShotTask<Self, S>) -> NonReadTask<A, S>;
}

/// What a one-shot request with `R` reports to its requester
pub(crate) type OneShotResult<R> =
    Result<<R as OneShotRequest>::Output, <<R as OneShotRequest>::Error as RequestError>::Public>;

/// A one-shot request with `R` that reports to a sink of the family `S`
pub(crate) type OneShotTask<R, S> = OneShot<R, <S as Completions>::Sink<OneShotResult<R>>>;

/// A task that sends one request and passes the parsed response to its requester's `done`
pub(crate) struct OneShot<R: OneShotRequest, D> {
    request: R,
    done: D,
}

impl<R: OneShotRequest, D: Complete<OneShotResult<R>>> OneShot<R, D> {
    pub(crate) fn new(request: R, done: D) -> Self {
        Self { request, done }
    }
}

impl<A: MasterApplication, S: Completions, R: OneShotRequest> From<OneShotTask<R, S>>
    for Task<A, S>
{
    fn from(value: OneShotTask<R, S>) -> Self {
        Task::Solicited(SolicitedTask::NonRead(R::wrap(value)))
    }
}

impl<R: OneShotRequest, D: Complete<OneShotResult<R>>> ResponseTask for OneShot<R, D> {
    type Output = R::Output;
    type Error = R::Error;

    fn function(&self) -> FunctionCode {
        self.request.function()
    }

    fn task_type(&self) -> TaskType {
        self.request.task_type()
    }

    fn write(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorDetail> {
        self.request.write(writer)
    }

    async fn on_response(&mut self, response: Response<'_>) -> Result<Step<R::Output>, R::Error> {
        self.request.parse(response).map(Step::Done)
    }

    fn complete(self, result: Result<R::Output, R::Error>) {
        self.done.complete(result.map_err(Into::into))
    }
}

pub(crate) enum NonReadTask<A: MasterApplication, S: Completions> {
    /// tasks that occur automatically during startup, or based on events or configuration,
    Auto(AutoTask),
    /// commands initiated from the user API
    Command(CommandTask<S::Sink<Result<(), CommandError>>>),
    /// time synchronization
    TimeSync(TimeSyncTask<TimeSyncSink<S>>),
    /// restart operation
    Restart(OneShotTask<RestartType, S>),
    /// write dead-bands
    DeadBands(OneShotTask<DeadBandsRequest, S>),
    /// Generic task for anything that doesn't have response object headers
    EmptyResponseTask(OneShotTask<EmptyResponseRequest, S>),
    /// Read file from the outstation, or a directory's listing
    FileRead(FileReadTask<A::FileReader, S::Sink<DirectoryResult>>),
    /// Send username/password and get back an auth key
    AuthFile(OneShotTask<AuthFileRequest, S>),
    /// Open a file on the outstation
    OpenFile(OneShotTask<OpenFileRequest, S>),
    /// Close a file on the outstation
    CloseFile(OneShotTask<CloseFileRequest, S>),
    /// Write a file block
    WriteFileBlock(OneShotTask<WriteBlockRequest, S>),
    /// get info about a file
    GetFileInfo(OneShotTask<GetFileInfoRequest, S>),
}

impl<A: MasterApplication, S: Completions> RequestWriter for SolicitedTask<A, S> {
    fn function(&self) -> FunctionCode {
        match self {
            Self::Read(task) => task.function(),
            Self::NonRead(task) => task.function(),
        }
    }

    fn write(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorDetail> {
        match self {
            Self::Read(task) => task.write(writer),
            Self::NonRead(task) => task.write(writer),
        }
    }
}

impl<A: MasterApplication, S: Completions> RequestWriter for ReadTask<A, S> {
    fn function(&self) -> FunctionCode {
        FunctionCode::Read
    }

    fn write(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorDetail> {
        match self {
            ReadTask::PeriodicPoll(poll) => poll.format(writer)?,
            ReadTask::StartupIntegrity(classes) => classes.write(writer)?,
            ReadTask::EventScan(classes) => classes.write(writer)?,
            ReadTask::SingleRead(req) => req.format(writer)?,
        }
        Ok(())
    }
}

impl<A: MasterApplication, S: Completions> RequestWriter for NonReadTask<A, S> {
    fn function(&self) -> FunctionCode {
        self.identity().1
    }

    fn write(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorDetail> {
        match self {
            NonReadTask::Auto(t) => t.write(writer),
            NonReadTask::Command(t) => t.write(writer),
            NonReadTask::TimeSync(t) => t.write(writer),
            NonReadTask::Restart(t) => t.write(writer),
            NonReadTask::DeadBands(t) => t.write(writer),
            NonReadTask::EmptyResponseTask(t) => t.write(writer),
            NonReadTask::FileRead(t) => t.write(writer),
            NonReadTask::GetFileInfo(t) => t.write(writer),
            NonReadTask::OpenFile(t) => t.write(writer),
            NonReadTask::CloseFile(t) => t.write(writer),
            NonReadTask::WriteFileBlock(t) => t.write(writer),
            NonReadTask::AuthFile(t) => t.write(writer),
        }
    }
}

impl From<crate::app::format::WriteError> for TaskErrorDetail {
    fn from(_: crate::app::format::WriteError) -> Self {
        TaskErrorDetail::WriteError
    }
}

impl<A: MasterApplication, S: Completions> ReadTask<A, S> {
    pub(crate) fn wrap(self) -> Task<A, S> {
        Task::Solicited(SolicitedTask::Read(self))
    }

    /// The ReadType reported to the ReadHandler for this read's responses
    fn read_type(&self) -> ReadType {
        match self {
            ReadTask::StartupIntegrity(_) => ReadType::StartupIntegrity,
            ReadTask::PeriodicPoll(_) | ReadTask::EventScan(_) => ReadType::PeriodicPoll,
            ReadTask::SingleRead(_) => ReadType::SinglePoll,
        }
    }

    /// True if the read fails when the outstation reports an error and delivers no data. The
    /// automatic tasks complete regardless, because retrying can't change the outstation's answer,
    /// and their retry backoff would hold up polling
    pub(crate) fn fails_without_data(&self) -> bool {
        match self {
            Self::SingleRead(_) | Self::PeriodicPoll(_) => true,
            Self::StartupIntegrity(_) | Self::EventScan(_) => false,
        }
    }

    /// How a failure of this task is logged. User reads don't log a shutdown or disable, which
    /// fails every queued read
    fn failure_log(&self, err: TaskErrorDetail) -> ReadFailureLog {
        match self {
            ReadTask::StartupIntegrity(_) | ReadTask::PeriodicPoll(_) | ReadTask::EventScan(_) => {
                ReadFailureLog::Warn(err)
            }
            ReadTask::SingleRead(_) => match err {
                TaskErrorDetail::Shutdown | TaskErrorDetail::Disabled => ReadFailureLog::Nothing,
                TaskErrorDetail::TooManyRequests
                | TaskErrorDetail::Link(_)
                | TaskErrorDetail::Io(_)
                | TaskErrorDetail::Transport
                | TaskErrorDetail::RejectedByIin2(_)
                | TaskErrorDetail::MalformedResponse(_)
                | TaskErrorDetail::UnexpectedResponseHeaders
                | TaskErrorDetail::NonFinWithoutCon
                | TaskErrorDetail::NeverReceivedFir
                | TaskErrorDetail::UnexpectedFir
                | TaskErrorDetail::MultiFragmentResponse
                | TaskErrorDetail::ResponseTimeout
                | TaskErrorDetail::WriteError
                | TaskErrorDetail::BadEncoding(_)
                | TaskErrorDetail::NoSuchAssociation(_)
                | TaskErrorDetail::NoConnection
                | TaskErrorDetail::SystemTimeNotAvailable => ReadFailureLog::Warn(err),
            },
        }
    }

    fn log_failure(&self, err: TaskErrorDetail) {
        let ReadFailureLog::Warn(cause) = self.failure_log(err) else {
            return;
        };
        match self {
            ReadTask::StartupIntegrity(_) => {
                tracing::warn!("startup integrity scan failed: {cause}")
            }
            ReadTask::PeriodicPoll(poll) => {
                tracing::warn!("poll {} failed: {cause}", poll.run().serial)
            }
            ReadTask::EventScan(_) => tracing::warn!("automatic event scan failed: {cause}"),
            ReadTask::SingleRead(_) => tracing::warn!("read failed: {cause}"),
        }
    }

    /// Fail the read, reporting to its requester. An automatic read has none, so it's only logged
    pub(crate) fn on_task_error(self, err: TaskErrorDetail) {
        self.log_failure(err);
        if let ReadTask::SingleRead(task) = self {
            task.on_task_error(err);
        }
    }

    pub(crate) fn as_task_type(&self) -> TaskType {
        match self {
            Self::PeriodicPoll(_) => TaskType::PeriodicPoll,
            Self::StartupIntegrity(_) => TaskType::StartupIntegrity,
            Self::EventScan(_) => TaskType::AutoEventScan,
            Self::SingleRead(_) => TaskType::UserRead,
        }
    }
}

impl<A: MasterApplication, S: Completions> Association<A, S> {
    /// Perform any operation needed before sending and check that the task should still be sent
    pub(crate) fn start_task(
        &mut self,
        now: Now,
        task: QueuedTask<A, S>,
    ) -> Result<Task<A, S>, FailedStart<TimeSyncSink<S>>> {
        match task {
            QueuedTask::Ready(task) => Ok(task),
            QueuedTask::TimeSync(task) => self.start_time_sync(now, task).map(Task::from),
        }
    }

    /// Pass a read response's measurements to the read's own handler, if it has one, or to the
    /// association's, returning what was delivered
    pub(crate) async fn deliver_read_response(
        &mut self,
        task: &mut ReadTask<A, S>,
        header: ResponseHeader,
        objects: ProcessableResponse<'_>,
    ) -> Delivered {
        let read_type = task.read_type();
        match task {
            ReadTask::SingleRead(SingleReadTask {
                custom_handler: Some(reader),
                ..
            }) => extract_measurements(read_type, header, objects, reader.as_mut()).await,
            _ => self.handle_read_response(read_type, header, objects).await,
        }
    }

    /// Complete a read, given whether it returned events without an IIN2 request error. Returns
    /// the run of a periodic poll, for the caller to schedule its next run with
    /// [`Self::complete_poll`]
    pub(crate) fn complete_read(
        &mut self,
        task: ReadTask<A, S>,
        events_without_request_errors: bool,
    ) -> Option<PollRun> {
        match task {
            ReadTask::StartupIntegrity(_) => self.on_integrity_scan_complete(),
            ReadTask::PeriodicPoll(poll) => return Some(poll.run()),
            ReadTask::EventScan(_) => self.on_event_scan_complete(events_without_request_errors),
            ReadTask::SingleRead(task) => task.on_complete(),
        }
        None
    }

    /// Fail a read that ran: an automatic scan reschedules, a user read reports to its requester.
    /// Returns the run of a periodic poll, for the caller to schedule its next run with
    /// [`Self::complete_poll`] or to disable it
    pub(crate) fn fail_read(
        &mut self,
        now: Now,
        task: ReadTask<A, S>,
        err: TaskErrorDetail,
    ) -> Option<PollRun> {
        task.log_failure(err);
        match task {
            ReadTask::StartupIntegrity(_) => self.on_integrity_scan_failure(now),
            ReadTask::PeriodicPoll(poll) => return Some(poll.run()),
            ReadTask::EventScan(_) => self.on_event_scan_failure(now),
            ReadTask::SingleRead(task) => task.on_task_error(err),
        }
        None
    }

    /// Fail a non-read task that ran: an automatic task or time synchronization updates the
    /// schedule, any other task reports to its requester
    pub(crate) fn fail_non_read(
        &mut self,
        now: Now,
        task: NonReadTask<A, S>,
        err: TaskErrorDetail,
    ) {
        match task {
            NonReadTask::Auto(task) => self.complete_auto_task(now, &task, Err(err)),
            NonReadTask::TimeSync(task) => self.complete_time_sync(now, task, Err(err.into())),
            task => task.on_task_error(err),
        }
    }

    /// Complete a non-read task that is done: an automatic task or time synchronization updates the
    /// schedule, any other task reports to its requester. Returns the outcome as the session sees it
    pub(crate) fn complete_non_read(
        &mut self,
        now: Now,
        done: NonReadDone<A, S>,
    ) -> Result<(), TaskErrorDetail> {
        match done {
            NonReadDone::Auto(task, result) => {
                self.complete_auto_task(now, &task, result);
                result
            }
            NonReadDone::TimeSync(task, result) => {
                self.complete_time_sync(now, task, result);
                result.map_err(RequestError::task_error)
            }
            NonReadDone::Command(done) => done.complete(),
            NonReadDone::Restart(done) => done.complete(),
            NonReadDone::DeadBands(done) => done.complete(),
            NonReadDone::EmptyResponseTask(done) => done.complete(),
            NonReadDone::FileRead(done) => done.complete(),
            NonReadDone::AuthFile(done) => done.complete(),
            NonReadDone::OpenFile(done) => done.complete(),
            NonReadDone::CloseFile(done) => done.complete(),
            NonReadDone::WriteFileBlock(done) => done.complete(),
            NonReadDone::GetFileInfo(done) => done.complete(),
            NonReadDone::Failed(task, err) => {
                self.fail_non_read(now, task, err);
                Err(err)
            }
        }
    }
}

impl<A: MasterApplication, S: Completions> NonReadTask<A, S> {
    /// The task's type and the function of its current request, which can change as it
    /// advances: SELECT then OPERATE, or a file read's OPEN, READ and CLOSE
    pub(crate) fn identity(&self) -> (TaskType, FunctionCode) {
        match self {
            Self::Command(task) => (task.task_type(), task.function()),
            Self::Auto(task) => (task.task_type(), task.function()),
            Self::TimeSync(task) => (task.task_type(), task.function()),
            Self::Restart(task) => (task.task_type(), task.function()),
            Self::DeadBands(task) => (task.task_type(), task.function()),
            Self::EmptyResponseTask(task) => (task.task_type(), task.function()),
            Self::FileRead(task) => (task.task_type(), task.function()),
            Self::GetFileInfo(task) => (task.task_type(), task.function()),
            Self::OpenFile(task) => (task.task_type(), task.function()),
            Self::CloseFile(task) => (task.task_type(), task.function()),
            Self::WriteFileBlock(task) => (task.task_type(), task.function()),
            Self::AuthFile(task) => (task.task_type(), task.function()),
        }
    }

    /// Fail the task, reporting to its requester. An automatic task has none
    pub(crate) fn on_task_error(self, err: TaskErrorDetail) {
        match self {
            Self::Command(task) => fail(task, err),
            Self::TimeSync(task) => task.on_task_error(err),
            Self::Auto(_) => {}
            Self::Restart(task) => fail(task, err),
            Self::DeadBands(task) => fail(task, err),
            Self::EmptyResponseTask(task) => fail(task, err),
            Self::FileRead(task) => fail(task, err),
            Self::GetFileInfo(task) => fail(task, err),
            Self::OpenFile(task) => fail(task, err),
            Self::CloseFile(task) => fail(task, err),
            Self::WriteFileBlock(task) => fail(task, err),
            Self::AuthFile(task) => fail(task, err),
        }
    }
}

#[cfg(test)]
mod test {
    use core::time::Duration;

    use super::*;
    use crate::app::{ObjectParseError, Period};
    use crate::master::association::Next;
    use crate::master::poll::PollMap;
    use crate::master::request::ReadRequest;
    use crate::master::test_fixtures::{NullHandler, TestCompletions, TestSink};
    use crate::util::clock::MonotonicTime;

    /// A run of a class 1, 2 and 3 poll
    fn active_poll() -> ActivePoll {
        let now = MonotonicTime::from_elapsed(Duration::ZERO);
        let mut polls = PollMap::new();
        let request = ReadRequest::new().add_classes(Classes::class123());
        polls.add(
            0,
            request.into(),
            Period::saturating(Duration::from_secs(1)),
            None,
        );
        polls.demand(0, now);
        let Next::Now(poll) = polls.next(now) else {
            panic!("the poll isn't due");
        };
        poll
    }

    fn read_tasks() -> [ReadTask<NullHandler, TestCompletions>; 4] {
        [
            ReadTask::StartupIntegrity(Classes::all()),
            ReadTask::PeriodicPoll(active_poll()),
            ReadTask::EventScan(EventClasses::all()),
            ReadTask::SingleRead(SingleReadTask::new(
                ReadRequest::new().add_classes(Classes::all()),
                TestSink::discard(),
            )),
        ]
    }

    #[test]
    fn every_read_task_warns_with_the_cause() {
        let causes = [
            TaskErrorDetail::MalformedResponse(ObjectParseError::InsufficientBytes),
            TaskErrorDetail::ResponseTimeout,
            TaskErrorDetail::TooManyRequests,
            TaskErrorDetail::NoConnection,
        ];
        for task in read_tasks() {
            for cause in causes {
                assert_eq!(
                    task.failure_log(cause),
                    ReadFailureLog::Warn(cause),
                    "{:?}",
                    task.as_task_type()
                );
            }
        }
    }

    #[test]
    fn only_user_reads_skip_shutdown_and_disable() {
        for task in read_tasks() {
            let user_read = matches!(task, ReadTask::SingleRead(_));
            for cause in [TaskErrorDetail::Shutdown, TaskErrorDetail::Disabled] {
                let expected = if user_read {
                    ReadFailureLog::Nothing
                } else {
                    ReadFailureLog::Warn(cause)
                };
                assert_eq!(
                    task.failure_log(cause),
                    expected,
                    "{:?}",
                    task.as_task_type()
                );
            }
        }
    }
}
