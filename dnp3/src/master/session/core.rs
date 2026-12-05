// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::Future;
use std::time::Duration;

use tracing::Span;

use super::phase::{Phase, PollOutcome};
use crate::app::parse::options::ParseOptions;
use crate::app::{FunctionCode, Period};
use crate::decode::CoreDecodeLevel;
use crate::link::constant::LINK_HEADER_LENGTH;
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
use crate::transport::real::reader::{self, Offer, ReadInput, ReceiveConfig, Stack, TransmitToken};
use crate::transport::real::writer::Chunk;
#[cfg(test)]
use crate::transport::real::writer::Transmission;
use crate::transport::FragmentAddr;
use crate::util::buffer::Buffer;
use crate::util::clock::{MonotonicTime, Now};
use crate::util::end::EndReason;

/// Sans-I/O DNP3 master: the associations, their scheduler, the task in progress and its transmit
/// buffer, with the transport and link layers that carry what it sends and receives.
///
/// It has no clock: the driver passes the time into each call. Nor does it know how requesters
/// wait for their results: each request carries a sink of the family `S`, which the core
/// completes once, when the request ends.
///
/// It starts once, then communicates in sessions: [`Self::begin_session`] when a connection is
/// up, [`Self::end_session`] when it's gone. Between sessions, and before the first, it refuses
/// user requests, discards what is read and schedules nothing, while associations and polls can
/// still be added and removed and their timers keep running.
pub(crate) struct MasterCore<A: MasterApplication, S: Completions> {
    phase: Phase<A, S>,
    tx: Buffer,
    stack: Stack,
    /// how responses are parsed
    parse_options: ParseOptions,
    associations: AssociationMap<A, S>,
}

impl<A: MasterApplication, S: Completions> MasterCore<A, S> {
    /// A core with `config`'s address, buffers and parsing, receiving as `receive` says, and
    /// `associations` with their polls, logging nothing until [`Self::set_decode_level`]
    pub(crate) fn new(
        config: &MasterConfig,
        receive: ReceiveConfig,
        associations: AssociationMap<A, S>,
    ) -> Self {
        Self {
            phase: Phase::new(),
            tx: config.tx_buffer_size.create_buffer(),
            stack: Stack::new(
                receive,
                LinkRole::Master,
                config.master_address,
                config.rx_buffer_size.value(),
            ),
            parse_options: config.parse_options(),
            associations,
        }
    }

    /// Log what is sent and received at `level` from now on
    pub(crate) fn set_decode_level(&mut self, level: CoreDecodeLevel) {
        self.stack.set_level(level);
    }

    /// The level [`Self::set_decode_level`] last set
    #[cfg(test)]
    pub(super) fn decode_level(&self) -> CoreDecodeLevel {
        self.stack.level()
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
    /// partly written is dropped, and the connection starts over: what was received and the reply
    /// to it are forgotten, and the transport sequence starts over.
    ///
    /// A connection identified by the link `header` it received first starts with that header,
    /// which the first read arm processes as if it had been read then.
    pub(super) fn begin_session(&mut self, now: Now, header: Option<&[u8; LINK_HEADER_LENGTH]>) {
        // a no-op after `end_session` or `abandon`, so no transmission crosses into the session
        // however the last one ended
        self.phase.abandon();
        self.stack.reset();
        if let Some(header) = header {
            self.stack.seed(header);
        }
        self.associations.begin_session(now);
    }

    /// Fail the task in progress, if any, at `now`, as the session ends for `reason`
    pub(super) fn fail_active(&mut self, reason: EndReason, now: Now) {
        let span = self.phase.span().clone();
        let _span = span.enter();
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

    /// The length of the fragment the transmission being sent carries, or none for a link status
    /// request, and how far its frames have got, if one is being sent, and the transport sequence
    /// number the next frame it formats takes
    #[cfg(test)]
    pub(super) fn formatting(&self) -> (Option<(Option<usize>, Transmission)>, u8) {
        (self.phase.transmission(), self.stack.next_seq())
    }

    /// The buffer a transmission's fragment is formatted into, which its frames are formatted from
    #[cfg(test)]
    pub(super) fn tx_buffer(&mut self) -> &mut Buffer {
        &mut self.tx
    }

    /// Drive the task in progress at `now`, or start the next one, returning a [`Transmit`]
    /// borrow token with the next bytes to write, a [`Wait`] token for the read arm with the
    /// deadline to wait on, or [`Output::Repoll`] when a task ended without either.
    ///
    /// A transmission is formatted once, when it's first polled, and its frames one per poll. A
    /// link-layer reply goes on the wire before anything else: while one waits, a formatted
    /// transmission offers it first and doesn't format its first frame until it's written, so
    /// nothing the frame logs or numbers comes before the reply. A transmission that has started
    /// offers its next frame, or the same frame again if it wasn't written, before anything else.
    ///
    /// Between sessions, it waits with no deadline, and its read arm discards what is read: a poll
    /// that falls due waits for the next session, rather than waking the driver until then.
    pub(super) fn poll(&mut self, now: Now) -> Output<'_, A, S> {
        if !self.is_online() {
            return Output::Wait {
                read: Wait::new(Input { core: self }),
                deadline: None,
            };
        }
        self.associations.enter(now);
        let level = self.stack.level();
        let outcome = self.phase.poll(
            &mut self.tx,
            self.stack.formatter(),
            level,
            &mut self.associations,
        );
        let offer = match outcome {
            PollOutcome::Repoll => return Output::Repoll,
            PollOutcome::Wait(deadline) => {
                return Output::Wait {
                    read: Wait::new(Input { core: self }),
                    deadline,
                }
            }
            PollOutcome::Held(reply) => Offer::Reply(reply),
            PollOutcome::Transmit { len, destination } => Offer::Frame { len, destination },
        };
        Output::Transmit(Transmit { core: self, offer })
    }
}

/// Output of [`MasterCore::poll`].
#[must_use]
pub(super) enum Output<'a, A: MasterApplication, S: Completions> {
    /// Write these bytes, then call [`Transmit::written`] once the write completes.
    Transmit(Transmit<'a, A, S>),
    /// Run the read arm, until it has input, the deadline passes if there is one, or a handle
    /// message needs the core. The deadline is a response's, or, when no task is due, the time the
    /// next one is.
    Wait {
        read: Wait<'a, A, S>,
        deadline: Option<MonotonicTime>,
    },
    /// A task ended, or a time sync failed to start, without anything to transmit or wait for:
    /// poll again.
    ///
    /// A task boundary is reported by a later poll once any transmission the core already owes,
    /// such as a confirm of an unsolicited response that arrived after the task ended, is sent.
    Repoll,
}

/// Borrow token for the next bytes of a transmission to write.
///
/// Holding `Transmit<'_, A, S>` borrows the [`MasterCore`], statically preventing input or another
/// `poll` while a write is underway. Call [`Self::written`] once the write completes, or fail the
/// task with [`MasterCore::fail_active`] if the write fails. Dropping `Transmit` without calling
/// [`Self::written`] changes nothing, so the next `poll` offers the same bytes again.
#[must_use]
pub(super) struct Transmit<'a, A: MasterApplication, S: Completions> {
    core: &'a mut MasterCore<A, S>,
    offer: Offer,
}

impl<'a, A: MasterApplication, S: Completions> Transmit<'a, A, S> {
    /// The next bytes to write, and where to: the same on every call until [`Self::written`]
    pub(super) fn bytes(&self) -> Chunk<'_> {
        self.core.stack.bytes(&self.offer)
    }

    /// What [`MasterCore::formatting`] says while the core is borrowed
    #[cfg(test)]
    pub(super) fn formatting(&self) -> (Option<(Option<usize>, Transmission)>, u8) {
        self.core.formatting()
    }

    /// Whether the bytes are a link-layer reply, ahead of the transmission
    #[cfg(test)]
    pub(super) fn is_reply(&self) -> bool {
        matches!(self.offer, Offer::Reply(_))
    }

    /// All of the bytes were written at `now`. After the last bytes of a transmission, commit it,
    /// which starts the wait for a response, completes a command that expects none, or goes on
    /// from a confirm.
    ///
    /// Returns the core while the transmission has bytes left, so the caller can poll it for the
    /// next: after a link-layer reply, the transmission it went ahead of, whose first frame is all
    /// the next poll can offer, since its request is already formatted.
    pub(super) fn written(self, now: Now) -> Option<&'a mut MasterCore<A, S>> {
        let MasterCore {
            phase,
            stack,
            associations,
            ..
        } = &mut *self.core;
        match self.offer {
            Offer::Reply(_) => {
                stack.reply_written();
                Some(self.core)
            }
            Offer::Frame { .. } => phase.written(associations, now).then_some(self.core),
        }
    }
}

impl<A: MasterApplication, S: Completions> TransmitToken for Transmit<'_, A, S> {
    fn bytes(&self) -> Chunk<'_> {
        Transmit::bytes(self)
    }

    fn next(self, now: Now) -> Option<Self> {
        match self.written(now)?.poll(now) {
            Output::Transmit(next) => Some(next),
            // unreachable: the core is returned only while a transmission has bytes left, which
            // come from the request already formatted
            Output::Wait { .. } | Output::Repoll => None,
        }
    }
}

/// Borrow token for the read arm, which the driver steps until it has input for the core
pub(super) type Wait<'a, A, S> = reader::Wait<Input<'a, A, S>>;

/// What [`Wait::step`] says the read arm does next
#[cfg(test)]
pub(super) type ReadStep<'a, A, S> = reader::ReadStep<Input<'a, A, S>>;

/// Borrow token for a fragment or link-layer message that is ready for the core, which the read
/// arm's tokens wrap until it's ready. What the read arm and the input log goes in the span of
/// the task in progress, if any.
#[must_use]
pub(super) struct Input<'a, A: MasterApplication, S: Completions> {
    core: &'a mut MasterCore<A, S>,
}

impl<A: MasterApplication, S: Completions> ReadInput for Input<'_, A, S> {
    fn stack(&self) -> &Stack {
        &self.core.stack
    }

    fn parts(&mut self) -> (&mut Stack, &Span) {
        (&mut self.core.stack, self.core.phase.span())
    }

    fn online(&self) -> bool {
        self.core.is_online()
    }
}

impl<'a, A: MasterApplication, S: Completions> Input<'a, A, S> {
    /// Process the fragment or link-layer message that arrived at `now`, staging any confirm or
    /// request to be returned by the next [`MasterCore::poll`]. Input comes only out of the read
    /// arm, which yields it only during a session, while no transmission is staged.
    ///
    /// The input is taken and parsed when the future is first polled, so dropping the future
    /// before then leaves it ready. A task that ended before it stays for a later poll to report
    /// with [`Output::Repoll`], once any confirm the input stages is sent. Dropping the future while
    /// it awaits a callback drops the task in progress without reporting it.
    ///
    /// The core takes `now` when this is called, not when the future is first polled. It's not an
    /// `async fn`, which would keep `now` in its future for as long as it runs.
    pub(super) fn handle(self, now: Now) -> impl Future<Output = ()> + 'a {
        let MasterCore {
            phase,
            stack,
            parse_options,
            associations,
            ..
        } = self.core;
        associations.enter(now);
        let level = stack.level().application;
        phase.input(associations, stack.receiver(), *parse_options, level)
    }
}
