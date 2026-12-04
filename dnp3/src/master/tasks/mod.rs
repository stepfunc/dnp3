// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::Future;

use crate::app::format::write::HeaderWriter;
use crate::app::parse::parser::Response;
use crate::app::FunctionCode;
use crate::app::ResponseHeader;
use crate::master::association::Association;
use crate::master::error::{
    CommandError, CommandErrorKind, TaskError, TaskErrorKind, TimeSyncError, TimeSyncErrorKind,
};
use crate::master::extract::{extract_measurements, Delivered, ProcessableResponse};
use crate::master::file::{FileError, FileErrorKind};
use crate::master::poll::Poll;
use crate::master::promise::Promise;
use crate::master::request::{Classes, EventClasses};
use crate::master::tasks::auto::AutoTask;
use crate::master::tasks::command::CommandTask;
use crate::master::tasks::command_no_ack::CommandNoAckTask;
use crate::master::tasks::read::SingleReadTask;
use crate::master::tasks::restart::RestartType;
use crate::master::tasks::time::{PendingTimeSync, TimeSyncTask};
use crate::master::{MasterApplication, ReadType, TaskType};

use crate::master::tasks::deadbands::DeadBandsRequest;
use crate::master::tasks::empty_response::EmptyResponseRequest;
use crate::master::tasks::file::authenticate::AuthFileRequest;
use crate::master::tasks::file::close::CloseFileRequest;
use crate::master::tasks::file::get_info::GetFileInfoRequest;
use crate::master::tasks::file::open::OpenFileRequest;
use crate::master::tasks::file::read::FileReadTask;
use crate::master::tasks::file::write_block::WriteBlockRequest;
use crate::transport::FragmentAddr;
use crate::util::clock::MonotonicClock;

pub(crate) mod auto;
pub(crate) mod command;
pub(crate) mod command_no_ack;
pub(crate) mod deadbands;
pub(crate) mod empty_response;

pub(crate) mod file;
pub(crate) mod read;
pub(crate) mod restart;
pub(crate) mod time;

/// Queued task requiring I/O
pub(crate) struct AssociationTask<A: MasterApplication> {
    /// Destination addresses for tasks
    pub(crate) dest: FragmentAddr,
    /// Actual task to perform
    pub(crate) details: Task<A>,
}

impl<A: MasterApplication> AssociationTask<A> {
    pub(crate) fn new(dest: FragmentAddr, details: Task<A>) -> Self {
        Self { dest, details }
    }
}

/// A task whose requests the outstation answers with solicited responses
pub(crate) enum SolicitedTask<A: MasterApplication> {
    /// Reads require handling for multi-fragmented responses
    Read(ReadTask<A>),
    /// NonRead tasks always require FIR/FIN == 1, but might require multiple read/response cycles, e.g. SBO
    NonRead(NonReadTask<A>),
}

pub(crate) enum Task<A: MasterApplication> {
    /// An application layer task the outstation answers
    Solicited(SolicitedTask<A>),
    /// A command the outstation never responds to, complete once it is sent
    NoResponse(CommandNoAckTask),
    /// Send link status request
    LinkStatus(Promise<Result<(), TaskError>>),
}

/// A task waiting for the scheduler to start it
pub(crate) enum QueuedTask<A: MasterApplication> {
    /// Ready to send as is
    Ready(Task<A>),
    /// Captures the time its first request is based on when it starts
    TimeSync(PendingTimeSync),
}

impl<A: MasterApplication> From<Task<A>> for QueuedTask<A> {
    fn from(task: Task<A>) -> Self {
        Self::Ready(task)
    }
}

impl<A: MasterApplication> From<PendingTimeSync> for QueuedTask<A> {
    fn from(task: PendingTimeSync) -> Self {
        Self::TimeSync(task)
    }
}

impl<A: MasterApplication> QueuedTask<A> {
    /// Fail a task that never ran, reporting to its requester
    pub(crate) fn on_task_error(self, err: TaskErrorKind) {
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

impl<A: MasterApplication> SolicitedTask<A> {
    /// The task's type and the function of its current request
    pub(crate) fn identity(&self) -> (TaskType, FunctionCode) {
        match self {
            SolicitedTask::Read(t) => (t.as_task_type(), FunctionCode::Read),
            SolicitedTask::NonRead(t) => t.identity(),
        }
    }

    /// Fail the task, reporting to its requester
    pub(crate) fn on_task_error(self, err: TaskErrorKind) {
        match self {
            Self::NonRead(task) => task.on_task_error(err),
            Self::Read(task) => task.on_task_error(err),
        }
    }
}

impl<A: MasterApplication> Task<A> {
    /// Fail the task, reporting to its requester
    pub(crate) fn on_task_error(self, err: TaskErrorKind) {
        match self {
            Self::Solicited(task) => task.on_task_error(err),
            Self::NoResponse(task) => task.on_task_error(err),
            Self::LinkStatus(promise) => promise.complete(Err(err.into())),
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
    fn write(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorKind>;
}

pub(crate) enum ReadTask<A: MasterApplication> {
    /// Periodic polls that are configured when creating associations
    PeriodicPoll(Poll),
    /// Integrity poll that occurs during startup, or after outstation restarts
    StartupIntegrity(Classes),
    /// Event scan when IIN bit is detected
    EventScan(EventClasses),
    /// One-time read request
    SingleRead(SingleReadTask<A::RequestReader>),
}

/// How a failed read task is logged
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum ReadFailureLog {
    /// Log a warning that names the cause
    Warn(TaskErrorKind),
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

    fn write(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorKind>;

    /// Handle the response to the last request
    fn on_response(
        &mut self,
        response: Response<'_>,
    ) -> impl Future<Output = Result<Step<Self::Output>, Self::Error>>;

    /// Report the outcome to whoever is waiting for it
    fn complete(self, result: Result<Self::Output, Self::Error>);
}

/// Why a task failed, as its requester sees it
pub(crate) trait RequestError: Copy + From<TaskErrorKind> {
    /// Public opaque error returned to the caller
    type Public: From<Self>;

    /// The error the session and the association see when the task fails
    fn task_error(self) -> TaskErrorKind;
}

impl RequestError for TaskErrorKind {
    type Public = TaskError;

    fn task_error(self) -> TaskErrorKind {
        self
    }
}

impl RequestError for CommandErrorKind {
    type Public = CommandError;

    fn task_error(self) -> TaskErrorKind {
        match self {
            CommandErrorKind::Task(err) => err,
            CommandErrorKind::Response(_) => TaskErrorKind::UnexpectedResponseHeaders,
        }
    }
}

impl RequestError for TimeSyncErrorKind {
    type Public = TimeSyncError;

    fn task_error(self) -> TaskErrorKind {
        match self {
            TimeSyncErrorKind::Task(err) => err,
            TimeSyncErrorKind::ClockRollback
            | TimeSyncErrorKind::BadOutstationTimeDelay(_)
            | TimeSyncErrorKind::Overflow
            | TimeSyncErrorKind::StillNeedsTime => TaskErrorKind::UnexpectedResponseHeaders,
        }
    }
}

impl RequestError for FileErrorKind {
    type Public = FileError;

    fn task_error(self) -> TaskErrorKind {
        match self {
            FileErrorKind::Task(err) => err,
            FileErrorKind::BadStatus(_)
            | FileErrorKind::WrongHandle
            | FileErrorKind::NoPermission
            | FileErrorKind::BadBlockNum
            | FileErrorKind::AbortByUser
            | FileErrorKind::MaxLengthExceeded => TaskErrorKind::UnexpectedResponseHeaders,
        }
    }
}

/// Handle a response, returning the task if it has another request to send, or its outcome
async fn respond<A: MasterApplication, T: ResponseTask>(
    mut task: T,
    response: Response<'_>,
    next: impl FnOnce(T) -> NonReadTask<A>,
    done: impl FnOnce(Done<T>) -> NonReadDone<A>,
) -> NonReadStep<A> {
    let result = match task.on_response(response).await {
        Ok(Step::Next) => return NonReadStep::Next(next(task)),
        Ok(Step::Done(output)) => Ok(output),
        Err(err) => Err(err),
    };
    NonReadStep::Done(done(Done { task, result }))
}

fn fail<T: ResponseTask>(task: T, err: TaskErrorKind) {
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
    fn complete(self) -> Result<(), TaskErrorKind> {
        let result = match &self.result {
            Ok(_) => Ok(()),
            Err(err) => Err(err.task_error()),
        };
        self.task.complete(self.result);
        result
    }
}

/// What a non-read task does after it handles a response
pub(crate) enum NonReadStep<A: MasterApplication> {
    /// send the task's next request
    Next(NonReadTask<A>),
    /// the task is done, and completes with this outcome
    Done(NonReadDone<A>),
}

/// A non-read task that is done, holding its outcome until it completes
pub(crate) enum NonReadDone<A: MasterApplication> {
    Auto(AutoTask, Result<(), TaskErrorKind>),
    Command(Done<CommandTask>),
    TimeSync(TimeSyncTask, Result<(), TimeSyncErrorKind>),
    Restart(Done<OneShot<RestartType>>),
    DeadBands(Done<OneShot<DeadBandsRequest>>),
    EmptyResponseTask(Done<OneShot<EmptyResponseRequest>>),
    FileRead(Done<FileReadTask<A::FileReader>>),
    AuthFile(Done<OneShot<AuthFileRequest>>),
    OpenFile(Done<OneShot<OpenFileRequest>>),
    CloseFile(Done<OneShot<CloseFileRequest>>),
    WriteFileBlock(Done<OneShot<WriteBlockRequest>>),
    GetFileInfo(Done<OneShot<GetFileInfoRequest>>),
    /// failed before or instead of handling a response, such as a rejection by IIN2
    Failed(NonReadTask<A>, TaskErrorKind),
}

impl<A: MasterApplication> NonReadDone<A> {
    /// The task, without its outcome
    pub(crate) fn into_task(self) -> NonReadTask<A> {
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
    type Output;
    type Error: RequestError;

    fn function(&self) -> FunctionCode;

    fn task_type(&self) -> TaskType;

    fn write(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorKind>;

    fn parse(&self, response: Response<'_>) -> Result<Self::Output, Self::Error>;

    fn wrap<A: MasterApplication>(task: OneShot<Self>) -> NonReadTask<A>;
}

/// A task that sends one request and passes the parsed response to its requester
pub(crate) struct OneShot<R: OneShotRequest> {
    request: R,
    promise: Promise<Result<R::Output, <R::Error as RequestError>::Public>>,
}

impl<R: OneShotRequest> OneShot<R> {
    pub(crate) fn new(
        request: R,
        promise: Promise<Result<R::Output, <R::Error as RequestError>::Public>>,
    ) -> Self {
        Self { request, promise }
    }
}

impl<A: MasterApplication, R: OneShotRequest> From<OneShot<R>> for Task<A> {
    fn from(value: OneShot<R>) -> Self {
        Task::Solicited(SolicitedTask::NonRead(R::wrap(value)))
    }
}

impl<R: OneShotRequest> ResponseTask for OneShot<R> {
    type Output = R::Output;
    type Error = R::Error;

    fn function(&self) -> FunctionCode {
        self.request.function()
    }

    fn task_type(&self) -> TaskType {
        self.request.task_type()
    }

    fn write(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorKind> {
        self.request.write(writer)
    }

    async fn on_response(&mut self, response: Response<'_>) -> Result<Step<R::Output>, R::Error> {
        self.request.parse(response).map(Step::Done)
    }

    fn complete(self, result: Result<R::Output, R::Error>) {
        self.promise.complete(result.map_err(Into::into))
    }
}

pub(crate) enum NonReadTask<A: MasterApplication> {
    /// tasks that occur automatically during startup, or based on events or configuration,
    Auto(AutoTask),
    /// commands initiated from the user API
    Command(CommandTask),
    /// time synchronization
    TimeSync(TimeSyncTask),
    /// restart operation
    Restart(OneShot<RestartType>),
    /// write dead-bands
    DeadBands(OneShot<DeadBandsRequest>),
    /// Generic task for anything that doesn't have response object headers
    EmptyResponseTask(OneShot<EmptyResponseRequest>),
    /// Read file from the outstation
    FileRead(FileReadTask<A::FileReader>),
    /// Send username/password and get back an auth key
    AuthFile(OneShot<AuthFileRequest>),
    /// Open a file on the outstation
    OpenFile(OneShot<OpenFileRequest>),
    /// Close a file on the outstation
    CloseFile(OneShot<CloseFileRequest>),
    /// Write a file block
    WriteFileBlock(OneShot<WriteBlockRequest>),
    /// get info about a file
    GetFileInfo(OneShot<GetFileInfoRequest>),
}

impl<A: MasterApplication> RequestWriter for SolicitedTask<A> {
    fn function(&self) -> FunctionCode {
        match self {
            Self::Read(task) => task.function(),
            Self::NonRead(task) => task.function(),
        }
    }

    fn write(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorKind> {
        match self {
            Self::Read(task) => task.write(writer),
            Self::NonRead(task) => task.write(writer),
        }
    }
}

impl<A: MasterApplication> RequestWriter for ReadTask<A> {
    fn function(&self) -> FunctionCode {
        FunctionCode::Read
    }

    fn write(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorKind> {
        match self {
            ReadTask::PeriodicPoll(poll) => poll.format(writer)?,
            ReadTask::StartupIntegrity(classes) => classes.write(writer)?,
            ReadTask::EventScan(classes) => classes.write(writer)?,
            ReadTask::SingleRead(req) => req.format(writer)?,
        }
        Ok(())
    }
}

impl<A: MasterApplication> RequestWriter for NonReadTask<A> {
    fn function(&self) -> FunctionCode {
        self.identity().1
    }

    fn write(&self, writer: &mut HeaderWriter) -> Result<(), TaskErrorKind> {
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

impl From<crate::app::format::WriteError> for TaskErrorKind {
    fn from(_: crate::app::format::WriteError) -> Self {
        TaskErrorKind::WriteError
    }
}

impl<A: MasterApplication> ReadTask<A> {
    pub(crate) fn wrap(self) -> Task<A> {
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
    fn failure_log(&self, err: TaskErrorKind) -> ReadFailureLog {
        match self {
            ReadTask::StartupIntegrity(_) | ReadTask::PeriodicPoll(_) | ReadTask::EventScan(_) => {
                ReadFailureLog::Warn(err)
            }
            ReadTask::SingleRead(_) => match err {
                TaskErrorKind::Shutdown | TaskErrorKind::Disabled => ReadFailureLog::Nothing,
                TaskErrorKind::TooManyRequests
                | TaskErrorKind::Link(_)
                | TaskErrorKind::Transport
                | TaskErrorKind::RejectedByIin2(_)
                | TaskErrorKind::MalformedResponse(_)
                | TaskErrorKind::UnexpectedResponseHeaders
                | TaskErrorKind::NonFinWithoutCon
                | TaskErrorKind::NeverReceivedFir
                | TaskErrorKind::UnexpectedFir
                | TaskErrorKind::MultiFragmentResponse
                | TaskErrorKind::ResponseTimeout
                | TaskErrorKind::WriteError
                | TaskErrorKind::BadEncoding(_)
                | TaskErrorKind::NoSuchAssociation(_)
                | TaskErrorKind::NoConnection
                | TaskErrorKind::SystemTimeNotAvailable => ReadFailureLog::Warn(err),
            },
        }
    }

    fn log_failure(&self, err: TaskErrorKind) {
        let ReadFailureLog::Warn(cause) = self.failure_log(err) else {
            return;
        };
        match self {
            ReadTask::StartupIntegrity(_) => {
                tracing::warn!("startup integrity scan failed: {cause}")
            }
            ReadTask::PeriodicPoll(poll) => tracing::warn!("poll {} failed: {cause}", poll.id),
            ReadTask::EventScan(_) => tracing::warn!("automatic event scan failed: {cause}"),
            ReadTask::SingleRead(_) => tracing::warn!("read failed: {cause}"),
        }
    }

    /// Fail the read, reporting to its requester. An automatic read has none, so it's only logged
    pub(crate) fn on_task_error(self, err: TaskErrorKind) {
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

impl<A: MasterApplication> Association<A> {
    /// Perform any operation needed before sending and check that the task should still be sent
    ///
    /// Returning `None` means starting failed and the failure has already been reported.
    pub(crate) fn start_task<C: MonotonicClock>(
        &mut self,
        clock: &C,
        task: QueuedTask<A>,
    ) -> Option<Task<A>> {
        match task {
            QueuedTask::Ready(task) => Some(task),
            QueuedTask::TimeSync(task) => self.start_time_sync(clock, task).map(Task::from),
        }
    }

    /// Pass a read response's measurements to the read's own handler, if it has one, or to the
    /// association's, returning what was delivered
    pub(crate) async fn deliver_read_response(
        &mut self,
        task: &mut ReadTask<A>,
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

    /// Complete a read, given whether it returned events without an IIN2 request error
    pub(crate) fn complete_read<C: MonotonicClock>(
        &mut self,
        clock: &C,
        task: ReadTask<A>,
        events_without_request_errors: bool,
    ) {
        match task {
            ReadTask::StartupIntegrity(_) => self.on_integrity_scan_complete(),
            ReadTask::PeriodicPoll(poll) => self.complete_poll(clock, &poll),
            ReadTask::EventScan(_) => self.on_event_scan_complete(events_without_request_errors),
            ReadTask::SingleRead(task) => task.on_complete(),
        }
    }

    /// Fail a read that ran: an automatic read reschedules, a user read reports to its requester
    pub(crate) fn fail_read<C: MonotonicClock>(
        &mut self,
        clock: &C,
        task: ReadTask<A>,
        err: TaskErrorKind,
    ) {
        task.log_failure(err);
        match task {
            ReadTask::StartupIntegrity(_) => self.on_integrity_scan_failure(clock),
            ReadTask::PeriodicPoll(poll) => self.complete_poll(clock, &poll),
            ReadTask::EventScan(_) => self.on_event_scan_failure(clock),
            ReadTask::SingleRead(task) => task.on_task_error(err),
        }
    }

    /// Fail a non-read task that ran: an automatic task or time synchronization updates the
    /// schedule, any other task reports to its requester
    pub(crate) fn fail_non_read<C: MonotonicClock>(
        &mut self,
        clock: &C,
        task: NonReadTask<A>,
        err: TaskErrorKind,
    ) {
        match task {
            NonReadTask::Auto(task) => self.complete_auto_task(clock, &task, Err(err)),
            NonReadTask::TimeSync(task) => self.complete_time_sync(clock, task, Err(err.into())),
            task => task.on_task_error(err),
        }
    }

    /// Complete a non-read task that is done: an automatic task or time synchronization updates the
    /// schedule, any other task reports to its requester. Returns the outcome as the session sees it
    pub(crate) fn complete_non_read<C: MonotonicClock>(
        &mut self,
        clock: &C,
        done: NonReadDone<A>,
    ) -> Result<(), TaskErrorKind> {
        match done {
            NonReadDone::Auto(task, result) => {
                self.complete_auto_task(clock, &task, result);
                result
            }
            NonReadDone::TimeSync(task, result) => {
                self.complete_time_sync(clock, task, result);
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
                self.fail_non_read(clock, task, err);
                Err(err)
            }
        }
    }

    /// Handle the response to a non-read task, without completing it. A response with IIN2 bits
    /// that reject the request fails the task
    pub(crate) async fn handle_non_read_response<C: MonotonicClock>(
        &mut self,
        clock: &C,
        task: NonReadTask<A>,
        response: Response<'_>,
    ) -> NonReadStep<A> {
        use NonReadDone as D;
        use NonReadTask as T;
        let iin = response.header.iin;
        if iin.has_bad_request_error() {
            return NonReadStep::Done(D::Failed(task, TaskErrorKind::RejectedByIin2(iin)));
        }
        match task {
            T::Auto(task) => {
                // an automatic task takes one request
                let result = task.check_response(response);
                NonReadStep::Done(D::Auto(task, result))
            }
            T::TimeSync(task) => self.respond_time_sync(clock, task, response),
            T::Command(task) => respond(task, response, T::Command, D::Command).await,
            T::Restart(task) => respond(task, response, T::Restart, D::Restart).await,
            T::DeadBands(task) => respond(task, response, T::DeadBands, D::DeadBands).await,
            T::EmptyResponseTask(task) => {
                respond(task, response, T::EmptyResponseTask, D::EmptyResponseTask).await
            }
            T::FileRead(task) => respond(task, response, T::FileRead, D::FileRead).await,
            T::GetFileInfo(task) => respond(task, response, T::GetFileInfo, D::GetFileInfo).await,
            T::OpenFile(task) => respond(task, response, T::OpenFile, D::OpenFile).await,
            T::CloseFile(task) => respond(task, response, T::CloseFile, D::CloseFile).await,
            T::WriteFileBlock(task) => {
                respond(task, response, T::WriteFileBlock, D::WriteFileBlock).await
            }
            T::AuthFile(task) => respond(task, response, T::AuthFile, D::AuthFile).await,
        }
    }
}

impl<A: MasterApplication> NonReadTask<A> {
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
    pub(crate) fn on_task_error(self, err: TaskErrorKind) {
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
    use std::time::Duration;

    use super::*;
    use crate::app::ObjectParseError;
    use crate::master::request::ReadRequest;
    use crate::master::test_fixtures::NullHandler;
    use crate::util::clock::MonotonicTime;

    fn read_tasks() -> [ReadTask<NullHandler>; 4] {
        [
            ReadTask::StartupIntegrity(Classes::all()),
            ReadTask::PeriodicPoll(Poll::new(
                0,
                ReadRequest::new().add_classes(Classes::class123()),
                Duration::from_secs(1),
                MonotonicTime::from_elapsed(Duration::ZERO),
            )),
            ReadTask::EventScan(EventClasses::all()),
            ReadTask::SingleRead(SingleReadTask::new(
                ReadRequest::new().add_classes(Classes::all()),
                Promise::null(),
            )),
        ]
    }

    #[test]
    fn every_read_task_warns_with_the_cause() {
        let causes = [
            TaskErrorKind::MalformedResponse(ObjectParseError::InsufficientBytes),
            TaskErrorKind::ResponseTimeout,
            TaskErrorKind::TooManyRequests,
            TaskErrorKind::NoConnection,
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
            for cause in [TaskErrorKind::Shutdown, TaskErrorKind::Disabled] {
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
