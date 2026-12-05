// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::Future;
use std::num::NonZeroU16;
use std::time::Duration;

use super::phase::{Phase, PollOutcome};
use crate::app::{FunctionCode, Period};
use crate::decode::CoreDecodeLevel;
use crate::link::{EndpointAddress, LinkRole};
use crate::master::association::{AssociationConfig, AssociationEntry, AssociationMap};
use crate::master::completion::Completions;
use crate::master::error::{
    AssociationErrorKind, CommandError, PollErrorKind, Refused, TimeSyncError,
};
use crate::master::poll::PollId;
use crate::master::request::{
    CommandHeaders, CommandMode, PollRequest, ReadRequest, TimeSyncProcedure,
};
use crate::master::tasks::command::CommandTask;
use crate::master::tasks::command_no_ack::CommandNoAckTask;
use crate::master::tasks::deadbands::DeadBandsRequest;
use crate::master::tasks::empty_response::EmptyResponseRequest;
use crate::master::tasks::file::authenticate::AuthFileRequest;
use crate::master::tasks::file::close::CloseFileRequest;
use crate::master::tasks::file::directory::DirectoryResult;
use crate::master::tasks::file::get_info::GetFileInfoRequest;
use crate::master::tasks::file::open::OpenFileRequest;
use crate::master::tasks::file::read::{FileReadTask, FileReaderType};
use crate::master::tasks::file::write_block::WriteBlockRequest;
use crate::master::tasks::read::SingleReadTask;
use crate::master::tasks::restart::RestartType;
use crate::master::tasks::time::PendingTimeSync;
use crate::master::tasks::{OneShot, Task, TaskSink};
use crate::master::{
    AuthKey, BlockNumber, DeadBandHeader, DirReadConfig, FileCredentials, FileError, FileHandle,
    FileInfo, FileReadConfig, MasterApplication, MasterConfig, OpenFile, Request, TaskError,
};
use crate::phys::PhysAddr;
#[cfg(test)]
use crate::transport::real::writer::Transmission;
use crate::transport::real::writer::{Chunk, FrameFormatter};
use crate::transport::{FragmentAddr, TransportResponse};
use crate::util::buffer::Buffer;
use crate::util::clock::{MonotonicTime, Now};
use crate::util::end::EndReason;

/// Sans-I/O DNP3 master application layer: the associations, their scheduler, the task in
/// progress, the transmit buffer and the formatter of the link frames that carry it.
///
/// It has no clock: the driver passes the time into each call. Nor does it know how requesters
/// wait for their results: each request carries a sink of the family `S`, which the core
/// completes once, when the request ends.
///
/// It starts once, then communicates in sessions: [`Self::begin_session`] when a connection is
/// up, [`Self::end_session`] when it's gone. Between sessions, and before the first, it refuses
/// user requests, ignores input and schedules nothing, while associations and polls can still be
/// added and removed and their timers keep running.
pub(crate) struct MasterCore<A: MasterApplication, S: Completions> {
    phase: Phase<A, S>,
    tx: Buffer,
    formatter: FrameFormatter,
    level: CoreDecodeLevel,
    associations: AssociationMap<A, S>,
}

impl<A: MasterApplication, S: Completions> MasterCore<A, S> {
    /// A core with `config`'s address and transmit buffer, and `associations` with their polls,
    /// logging nothing until [`Self::set_decode_level`]
    pub(crate) fn new(config: &MasterConfig, associations: AssociationMap<A, S>) -> Self {
        Self {
            phase: Phase::new(),
            tx: config.tx_buffer_size.create_buffer(),
            formatter: FrameFormatter::new(LinkRole::Master, config.master_address),
            level: CoreDecodeLevel::default(),
            associations,
        }
    }

    /// Log what is sent at `level` from now on
    pub(crate) fn set_decode_level(&mut self, level: CoreDecodeLevel) {
        self.level = level;
    }

    /// The level [`Self::set_decode_level`] last set
    #[cfg(test)]
    pub(super) fn decode_level(&self) -> CoreDecodeLevel {
        self.level
    }

    #[cfg(test)]
    pub(crate) fn associations(&mut self) -> &mut AssociationMap<A, S> {
        &mut self.associations
    }

    /// Start the timers of the associations and polls added so far, such as keep-alives and
    /// periodic polls, at `now`, the first time it's called. Those added later start when they're
    /// added.
    pub(crate) fn start(&mut self, now: Now) {
        self.associations.start(now);
    }

    /// Start communicating at `now`, once a connection is up, starting the master if it hasn't.
    /// Poll deadlines and demands carry over from the session before, while a transmission left
    /// partly written is dropped and the transport sequence starts over
    pub(super) fn begin_session(&mut self, now: Now) {
        // a no-op after `end_session` or `abandon`, so no transmission crosses into the session
        // however the last one ended
        self.phase.abandon();
        self.formatter.reset();
        self.associations.begin_session(now);
    }

    /// Fail the task in progress, if any, at `now`, as the session ends for `reason`
    pub(super) fn fail_active(&mut self, reason: EndReason, now: Now) {
        self.associations.enter(now);
        self.phase.fail(&mut self.associations, reason.into());
    }

    /// Stop communicating at `now`, as the session ends for `reason`: fail the task in progress,
    /// if [`Self::fail_active`] didn't, then each association's queued requests in the order they
    /// were queued, and start each association over for the next session. The associations and
    /// their polls stay
    pub(super) fn end_session(&mut self, reason: EndReason, now: Now) {
        self.fail_active(reason, now);
        self.associations.end_session(reason.into());
    }

    /// Drop the task in progress without reporting it, and stop communicating, when the driver
    /// is dropped
    pub(super) fn abandon(&mut self) {
        self.phase.abandon();
        self.associations.disconnect();
    }

    /// Whether the master is communicating: from [`Self::begin_session`] until the session ends
    pub(super) fn is_online(&self) -> bool {
        self.associations.is_online()
    }

    /// Add an association at `now`, unless the master has one with its address, returning it so
    /// polls can be added to it
    pub(crate) fn add_association(
        &mut self,
        address: FragmentAddr,
        config: AssociationConfig,
        app: A,
        now: Now,
    ) -> Result<AssociationEntry<'_, A, S>, AssociationErrorKind> {
        self.associations.register(address, config, app, now)
    }

    /// Add a poll to the association with `address` at `now`. A poll whose READ can't be formatted
    /// is disabled the first time it runs.
    pub(crate) fn add_poll(
        &mut self,
        address: EndpointAddress,
        request: ReadRequest,
        period: Period,
        now: Now,
    ) -> Result<PollId, PollErrorKind> {
        let request = PollRequest::from(request);
        Ok(self.associations.add_poll(address, request, period, now)?)
    }

    /// Run the poll with `id` at `now`, or as soon as the master starts if it hasn't
    pub(crate) fn demand_poll(&mut self, id: PollId, now: Now) -> Result<(), PollErrorKind> {
        self.associations.demand_poll(id, now)
    }

    pub(crate) fn remove_poll(&mut self, id: PollId) -> Result<(), PollErrorKind> {
        self.associations.remove_poll(id)
    }

    /// Remove the association with `address`, failing its queued requests, and return its
    /// application, or `None` if the master has no such association. Its task in progress, if
    /// any, fails when it next needs the association
    pub(super) fn remove_association(&mut self, address: EndpointAddress) -> Option<A> {
        self.associations.remove(address)
    }

    pub(super) fn read(
        &mut self,
        address: EndpointAddress,
        request: ReadRequest,
        done: TaskSink<S>,
    ) -> Result<(), Refused> {
        let task = SingleReadTask::new(request, done);
        self.associations.enqueue(address, Task::from(task).into())
    }

    /// Read `request`, delivering its measurements to `reader` instead of the application. The
    /// reader comes boxed, as the task holds it, so a large one doesn't make every request larger
    pub(super) fn read_with(
        &mut self,
        address: EndpointAddress,
        request: ReadRequest,
        reader: Box<A::RequestReader>,
        done: TaskSink<S>,
    ) -> Result<(), Refused> {
        let task = SingleReadTask::new_with_custom_handler(request, reader, done);
        self.associations.enqueue(address, Task::from(task).into())
    }

    /// Send `request` with `function`, expecting an empty response
    pub(super) fn expect_empty_response(
        &mut self,
        address: EndpointAddress,
        function: FunctionCode,
        request: Request,
        done: TaskSink<S>,
    ) -> Result<(), Refused> {
        let task = OneShot::new(EmptyResponseRequest::new(function, request), done);
        self.associations.enqueue(address, Task::from(task).into())
    }

    pub(super) fn operate(
        &mut self,
        address: EndpointAddress,
        mode: CommandMode,
        headers: CommandHeaders,
        done: S::Sink<Result<(), CommandError>>,
    ) -> Result<(), Refused> {
        let task = CommandTask::from_mode(mode, headers, done);
        self.associations.enqueue(address, Task::from(task).into())
    }

    /// Operate with `DIRECT_OPERATE_NO_ACK`, which completes once it's written
    pub(super) fn operate_no_ack(
        &mut self,
        address: EndpointAddress,
        headers: CommandHeaders,
        done: TaskSink<S>,
    ) -> Result<(), Refused> {
        let task = CommandNoAckTask::new(headers, done);
        self.associations.enqueue(address, Task::from(task).into())
    }

    pub(super) fn cold_restart(
        &mut self,
        address: EndpointAddress,
        done: S::Sink<Result<Duration, TaskError>>,
    ) -> Result<(), Refused> {
        let task = OneShot::new(RestartType::ColdRestart, done);
        self.associations.enqueue(address, Task::from(task).into())
    }

    pub(super) fn warm_restart(
        &mut self,
        address: EndpointAddress,
        done: S::Sink<Result<Duration, TaskError>>,
    ) -> Result<(), Refused> {
        let task = OneShot::new(RestartType::WarmRestart, done);
        self.associations.enqueue(address, Task::from(task).into())
    }

    pub(super) fn synchronize_time(
        &mut self,
        address: EndpointAddress,
        procedure: TimeSyncProcedure,
        done: S::Sink<Result<(), TimeSyncError>>,
    ) -> Result<(), Refused> {
        let task = PendingTimeSync::user(procedure, done);
        self.associations.enqueue(address, task.into())
    }

    pub(super) fn write_dead_bands(
        &mut self,
        address: EndpointAddress,
        headers: Vec<DeadBandHeader>,
        done: TaskSink<S>,
    ) -> Result<(), Refused> {
        let task = OneShot::new(DeadBandsRequest::new(headers), done);
        self.associations.enqueue(address, Task::from(task).into())
    }

    /// Send a link status request, which completes when the link answers
    pub(super) fn check_link_status(
        &mut self,
        address: EndpointAddress,
        done: TaskSink<S>,
    ) -> Result<(), Refused> {
        self.associations
            .enqueue(address, Task::LinkStatus(Some(done)).into())
    }

    pub(super) fn get_file_auth_key(
        &mut self,
        address: EndpointAddress,
        credentials: FileCredentials,
        done: S::Sink<Result<AuthKey, FileError>>,
    ) -> Result<(), Refused> {
        let task = OneShot::new(AuthFileRequest { credentials }, done);
        self.associations.enqueue(address, Task::from(task).into())
    }

    pub(super) fn open_file(
        &mut self,
        address: EndpointAddress,
        request: OpenFileRequest,
        done: S::Sink<Result<OpenFile, FileError>>,
    ) -> Result<(), Refused> {
        let task = OneShot::new(request, done);
        self.associations.enqueue(address, Task::from(task).into())
    }

    pub(super) fn write_file_block(
        &mut self,
        address: EndpointAddress,
        handle: FileHandle,
        block_number: BlockNumber,
        block_data: Vec<u8>,
        done: S::Sink<Result<(), FileError>>,
    ) -> Result<(), Refused> {
        let request = WriteBlockRequest {
            handle,
            block_number,
            block_data,
        };
        self.associations
            .enqueue(address, Task::from(OneShot::new(request, done)).into())
    }

    pub(super) fn close_file(
        &mut self,
        address: EndpointAddress,
        handle: FileHandle,
        done: S::Sink<Result<(), FileError>>,
    ) -> Result<(), Refused> {
        let task = OneShot::new(CloseFileRequest { handle }, done);
        self.associations.enqueue(address, Task::from(task).into())
    }

    pub(super) fn get_file_info(
        &mut self,
        address: EndpointAddress,
        file_path: String,
        done: S::Sink<Result<FileInfo, FileError>>,
    ) -> Result<(), Refused> {
        let task = OneShot::new(GetFileInfoRequest::new(file_path), done);
        self.associations.enqueue(address, Task::from(task).into())
    }

    /// Read the file at `path` into `reader`, which is told exactly once how the read ended. The
    /// reader comes boxed, as the task holds it, so a large one doesn't make every request larger
    pub(super) fn read_file(
        &mut self,
        address: EndpointAddress,
        path: String,
        config: FileReadConfig,
        credentials: Option<FileCredentials>,
        reader: Box<A::FileReader>,
    ) -> Result<(), Refused> {
        // built before it's queued, so a refused read tells the reader why
        let reader = FileReaderType::user(reader);
        let task = FileReadTask::start(path, config, reader, credentials);
        self.associations.enqueue(address, Task::from(task).into())
    }

    /// Read the listing of the directory at `path`, which needs none of the application's file
    /// readers, and report it to `done`
    pub(super) fn read_directory(
        &mut self,
        address: EndpointAddress,
        path: String,
        config: DirReadConfig,
        credentials: Option<FileCredentials>,
        done: S::Sink<DirectoryResult>,
    ) -> Result<(), Refused> {
        // built before it's queued, so a refused read tells `done` why
        let reader = FileReaderType::directory(done);
        let task = FileReadTask::start(path, config.into(), reader, credentials);
        self.associations.enqueue(address, Task::from(task).into())
    }

    /// The tracing span of the task in progress, or none
    pub(super) fn span(&self) -> tracing::Span {
        self.phase.span().clone()
    }

    /// The length of the fragment the transmission being sent carries, or none for a link status
    /// request, and how far its frames have got, if one is being sent, and the transport sequence
    /// number the next frame it formats takes
    #[cfg(test)]
    pub(super) fn formatting(&self) -> (Option<(Option<usize>, Transmission)>, u8) {
        (self.phase.transmission(), self.formatter.next_seq())
    }

    /// The buffer a transmission's fragment is formatted into, which its frames are formatted from
    #[cfg(test)]
    pub(super) fn tx_buffer(&mut self) -> &mut Buffer {
        &mut self.tx
    }

    /// Drive the task in progress at `now`, or start the next one, returning a [`Transmit`]
    /// borrow token with the next bytes to write, the deadline to wait on, or [`Output::Repoll`]
    /// when a task ended without either.
    ///
    /// A transmission is formatted once, when it's first polled, and its frames one per poll. A
    /// transmission that has started offers its next frame, or the same frame again if it wasn't
    /// written, before anything else.
    ///
    /// Between sessions, it waits with no deadline: a poll that falls due waits for the next
    /// session, rather than waking the driver until then.
    pub(super) fn poll(&mut self, now: Now) -> Output<'_, A, S> {
        if !self.is_online() {
            return Output::Wait(None);
        }
        self.associations.enter(now);
        let outcome = self.phase.poll(
            &mut self.tx,
            &mut self.formatter,
            self.level,
            &mut self.associations,
        );
        match outcome {
            PollOutcome::Repoll => Output::Repoll,
            PollOutcome::Wait(deadline) => Output::Wait(deadline),
            PollOutcome::Transmit { len, destination } => Output::Transmit(Transmit {
                core: self,
                len,
                destination,
            }),
        }
    }

    /// Process one fragment or link-layer message that arrived at `now`, staging any confirm or
    /// request to be returned by the next [`Self::poll`]. Input between sessions is ignored.
    ///
    /// A task that ended before it stays for a later poll to report with [`Output::Repoll`], once
    /// any confirm the input stages is sent.
    /// Don't call it while a transmission is staged: input is then credited as link activity and
    /// otherwise ignored. Dropping the future while it awaits a callback drops the task in
    /// progress without reporting it.
    ///
    /// The core takes `now` when this is called, not when the future is first polled. It's not an
    /// `async fn`, which would keep `now` in its future for as long as it runs.
    pub(super) fn handle_input<'a>(
        &'a mut self,
        input: TransportResponse<'a>,
        now: Now,
    ) -> impl Future<Output = ()> + 'a {
        // offline, entering would run what the last task left for the next session, such as
        // telling the requester of a time sync that failed to start
        if self.is_online() {
            self.associations.enter(now);
        }
        self.phase.input(&mut self.associations, input)
    }
}

/// Output of [`MasterCore::poll`].
#[must_use]
pub(super) enum Output<'a, A: MasterApplication, S: Completions> {
    /// Write these bytes, then call [`Transmit::written`] once the write completes.
    Transmit(Transmit<'a, A, S>),
    /// Wait for input or a handle message, until this deadline if there is one: a response's,
    /// or, when no task is due, the time the next one is.
    Wait(Option<MonotonicTime>),
    /// A task ended, or a time sync failed to start, without anything to transmit or wait for:
    /// poll again.
    ///
    /// A task boundary is reported by a later poll once any transmission the core already owes,
    /// such as a confirm of an unsolicited response that arrived after the task ended, is sent.
    Repoll,
}

/// Borrow token for the next bytes of a transmission to write.
///
/// Holding `Transmit<'_, A, S>` borrows the [`MasterCore`], statically preventing `handle_input` or
/// another `poll` while a write is underway. Call [`Self::written`] once the write completes, or
/// fail the task with [`MasterCore::fail_active`] if the write fails. Dropping `Transmit` without
/// calling [`Self::written`] changes nothing, so the next `poll` offers the same bytes again.
#[must_use]
pub(super) struct Transmit<'a, A: MasterApplication, S: Completions> {
    core: &'a mut MasterCore<A, S>,
    /// how many bytes the formatter holds ready
    len: NonZeroU16,
    destination: PhysAddr,
}

impl<'a, A: MasterApplication, S: Completions> Transmit<'a, A, S> {
    /// The next bytes to write, and where to: the same on every call until [`Self::written`]
    pub(super) fn bytes(&self) -> Chunk<'_> {
        Chunk {
            bytes: self.core.formatter.bytes(self.len),
            destination: self.destination,
        }
    }

    /// The tracing span of the task that transmits, or none
    pub(super) fn span(&self) -> tracing::Span {
        self.core.span()
    }

    /// What [`MasterCore::formatting`] says while the core is borrowed
    #[cfg(test)]
    pub(super) fn formatting(&self) -> (Option<(Option<usize>, Transmission)>, u8) {
        self.core.formatting()
    }

    /// All of the bytes were written at `now`. After the last bytes of a transmission, commit it,
    /// which starts the wait for a response, completes a command that expects none, or goes on
    /// from a confirm.
    ///
    /// Returns the core while the transmission has bytes left, so the caller can poll it for the
    /// next.
    pub(super) fn written(self, now: Now) -> Option<&'a mut MasterCore<A, S>> {
        let MasterCore {
            phase,
            associations,
            ..
        } = &mut *self.core;
        phase.written(associations, now).then_some(self.core)
    }
}
