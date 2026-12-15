// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::future::Future;
use core::mem::DropGuard;
use core::time::Duration;

use super::phase::Phase;
use crate::app::parse::options::ParseOptions;
use crate::app::Period;
use crate::decode::DecodeLevel;
use crate::driver::token::{self, Action, Core, CoreOps, Input, PollOutcome};
use crate::driver::PhysAddr;
use crate::fmt::Span;
use crate::link::layer::Local;
use crate::link::parser::LinkIdentity;
use crate::link::{EndpointAddress, LinkRole};
use crate::link::{LinkErrorMode, LinkReadMode};
use crate::master::association::MasterSetup;
use crate::master::association::{AssociationConfig, AssociationMap, AssociationSetup};
use crate::master::completion::Completions;
use crate::master::error::TaskErrorDetail;
use crate::master::error::{AssociationError, PollError};
use crate::master::error::{CommandError, PollErrorDetail, TimeSyncError};
use crate::master::poll::PollId;
use crate::master::request::{
    CommandHeaders, CommandMode, PollRequest, ReadRequest, TimeSyncProcedure,
};
use crate::master::tasks::command::CommandTask;
use crate::master::tasks::command_no_ack::CommandNoAckTask;
use crate::master::tasks::deadbands::DeadBandsRequest;
use crate::master::tasks::empty_response::EmptyResponseFunction;
use crate::master::tasks::empty_response::EmptyResponseRequest;
use crate::master::tasks::file::authenticate::AuthFileRequest;
use crate::master::tasks::file::close::CloseFileRequest;
use crate::master::tasks::file::get_info::GetFileInfoRequest;
use crate::master::tasks::file::open::OpenFileRequest;
use crate::master::tasks::file::read::{FileReadTask, FileReaderType};
use crate::master::tasks::file::write_block::WriteBlockRequest;
use crate::master::tasks::read::SingleReadTask;
use crate::master::tasks::restart::RestartType;
use crate::master::tasks::time::PendingTimeSync;
use crate::master::tasks::{OneShot, QueuedTask, Task};
use crate::master::{
    AuthKey, BlockNumber, DeadBandHeader, FileCredentials, FileError, FileHandle, FileInfo,
    FileReadConfig, MasterApplication, MasterConfig, OpenFile, Request, TaskError,
};
use crate::transport::reader::ReceiveConfig;
use crate::transport::reader::Stack;
#[cfg(test)]
use crate::transport::writer::Transmission;
use crate::util::buffer::Buffer;
use crate::util::clock::{MonotonicTime, Now};
use crate::util::end::EndReason;

/// Sans-I/O DNP3 master: its associations and their polls, with the link and transport layers
///
/// It has no clock and does no I/O: your I/O code passes the time into each call and moves the
/// bytes. See the [`driver`](crate::driver) module for how. Each request carries a sink of the
/// family `S`, which the master completes once, when the request ends. A request method that
/// returns `Err(TaskError)` has already completed the sink with that error.
///
/// [`Self::begin_session`] returns the [`Session`] that runs the master while a connection is up.
/// Between sessions nothing is sent or read, but associations and polls can still be added and
/// removed. Complete a request that arrives then with [`Self::refusal`].
pub struct Master<A: MasterApplication, S: Completions> {
    phase: Phase<A, S>,
    tx: Buffer,
    stack: Stack,
    /// the master's link address, which its frames come from
    address: EndpointAddress,
    /// how responses are parsed
    parse_options: ParseOptions,
    associations: AssociationMap<A, S>,
}

impl<A: MasterApplication, S: Completions> core::fmt::Debug for Master<A, S> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Master").finish_non_exhaustive()
    }
}

impl<A: MasterApplication, S: Completions> Master<A, S> {
    /// A master on a stream, such as TCP, TLS or a serial port, with the associations and polls
    /// of `setup`
    ///
    /// `error_mode` says what the link layer does with a malformed frame. The master logs nothing
    /// until [`Management::set_decode_level`].
    pub fn stream(
        config: &MasterConfig,
        setup: MasterSetup<A, S>,
        error_mode: LinkErrorMode,
    ) -> Self {
        Self::build(config, ReceiveConfig::stream(error_mode), setup)
    }

    /// A master on a UDP socket, with the associations and polls of `setup`
    ///
    /// `read_mode` says whether a frame may span datagrams. Malformed frames are discarded. The
    /// master logs nothing until [`Management::set_decode_level`].
    pub fn udp(config: &MasterConfig, setup: MasterSetup<A, S>, read_mode: LinkReadMode) -> Self {
        Self::build(config, ReceiveConfig::udp(read_mode), setup)
    }

    fn build(config: &MasterConfig, receive: ReceiveConfig, setup: MasterSetup<A, S>) -> Self {
        Self {
            phase: Phase::new(),
            tx: config.tx_buffer_size.create_buffer(),
            stack: Stack::new(
                receive,
                LinkRole::Master,
                &[Local::new(config.master_address)],
                config.rx_buffer_size.value(),
            ),
            address: config.master_address,
            parse_options: config.parse_options(),
            associations: setup.into_associations(),
        }
    }

    /// Manage the master's associations, polls and decode level
    pub fn manage(&mut self) -> Management<'_, A, S> {
        Management { master: self }
    }

    /// Start communicating once a connection is up, returning the session that runs the master
    /// until it ends
    ///
    /// Pass the link `identity` a server read to identify a stream connection, and the session
    /// processes that header as if it had read it. Otherwise, and always on UDP, pass `None`.
    pub fn begin_session(&mut self, identity: Option<LinkIdentity>) -> Session<'_, A, S> {
        self.stack
            .reset(identity.as_ref().map(LinkIdentity::header));
        Session {
            guard: DropGuard::new(self, Self::drop_session),
        }
    }

    /// The error to complete a request to `address` with while no session is open:
    /// [`TaskErrorKind::NoConnection`], or [`TaskErrorKind::AssociationRemoved`] if the master has
    /// no such association
    ///
    /// [`TaskErrorKind::AssociationRemoved`]: crate::master::TaskErrorKind::AssociationRemoved
    /// [`TaskErrorKind::NoConnection`]: crate::master::TaskErrorKind::NoConnection
    pub fn refusal(&self, address: EndpointAddress) -> TaskError {
        if self.associations.contains(address) {
            TaskErrorDetail::NoConnection.into()
        } else {
            TaskErrorDetail::NoSuchAssociation(address).into()
        }
    }

    /// End the session of a dropped [`Session`] as shut down
    fn drop_session(&mut self) {
        self.end_session(EndReason::Shutdown);
    }

    /// End the session for `reason`: fail the task in progress, unless only the confirm of its
    /// final response, or of the fragment its read handler aborted a read on, is unsent, then
    /// each association's queued requests in the order they were queued, and start each
    /// association over for the next session. The associations and their polls stay
    fn end_session(&mut self, reason: EndReason) {
        let reason = reason.into();
        {
            let span = self.phase.span().clone();
            let _span = span.enter();
            self.phase.settle(&mut self.associations, reason);
        }
        self.associations.end_session(reason);
    }

    /// The length of the fragment the transmission being sent carries, or none for a link status
    /// request, and how far its frames have got, if one is being sent, and the transport sequence
    /// number the next frame it formats takes
    #[cfg(test)]
    pub(crate) fn formatting(&self) -> (Option<(Option<usize>, Transmission)>, u8) {
        (self.phase.transmission(), self.stack.next_seq())
    }
}

/// The master's associations, polls and decode level, which outlive its sessions
///
/// Get one from [`Master::manage`] between sessions or [`Session::manage`] during one.
pub struct Management<'a, A: MasterApplication, S: Completions> {
    master: &'a mut Master<A, S>,
}

impl<A: MasterApplication, S: Completions> Management<'_, A, S> {
    /// Add an association, as
    /// [`MasterSetup::add_association`](crate::master::MasterSetup::add_association) does,
    /// returning it to add polls to
    pub fn add_association(
        &mut self,
        address: EndpointAddress,
        destination: PhysAddr,
        config: AssociationConfig,
        app: A,
        now: MonotonicTime,
    ) -> Result<AssociationSetup<'_, A, S>, AssociationError> {
        self.master
            .associations
            .register(address, destination, config, app, now)
    }

    /// Remove the association with `address` and return its application, or `None` if there is
    /// no such association
    ///
    /// Its queued requests fail, as does its task in progress unless its final response was
    /// already processed. A transmission for it is dropped, so finish writing bytes of it already
    /// partly written, or end the connection, first.
    pub fn remove_association(&mut self, address: EndpointAddress) -> Option<A> {
        let app = self.master.associations.remove(address)?;
        self.master
            .phase
            .remove(address, &mut self.master.associations);
        Some(app)
    }

    /// Add a poll to the association with `address`, as
    /// [`AssociationSetup::add_poll`](crate::master::AssociationSetup::add_poll) does
    pub fn add_poll(
        &mut self,
        address: EndpointAddress,
        request: ReadRequest,
        period: Period,
        now: MonotonicTime,
    ) -> Result<PollId, PollError> {
        let request = PollRequest::from(request);
        let id = self
            .master
            .associations
            .add_poll(address, request, period, now)
            .map_err(PollErrorDetail::from)?;
        Ok(id)
    }

    /// Make the poll with `id` due now, so it runs at its association's next turn
    pub fn demand_poll(&mut self, id: PollId) -> Result<(), PollError> {
        Ok(self.master.associations.demand_poll(id)?)
    }

    /// Remove the poll with `id`
    pub fn remove_poll(&mut self, id: PollId) -> Result<(), PollError> {
        Ok(self.master.associations.remove_poll(id)?)
    }

    /// Log what is sent and received at `level` from now on
    pub fn set_decode_level(&mut self, level: DecodeLevel) {
        self.master.stack.set_level(level);
    }

    /// The level [`Self::set_decode_level`] last set
    pub fn decode_level(&self) -> DecodeLevel {
        self.master.stack.level()
    }
}

/// A master's communication session, from [`Master::begin_session`] until it ends
///
/// [`Self::poll`] returns the next thing for your I/O code to do, requests go through the
/// session, and [`Self::manage`] manages the master meanwhile. When the connection is gone, call
/// [`Self::end`], which hands the master back. Dropping the session ends it as
/// [`EndReason::Shutdown`].
///
/// A loop that runs the master between sessions and during them can hold one or the other:
///
/// ```
/// use dnp3_core::driver::{EndReason, LinkIdentity};
/// use dnp3_core::master::{Completions, Master, MasterApplication, Session};
///
/// enum Link<'a, A: MasterApplication, S: Completions> {
///     Offline(&'a mut Master<A, S>),
///     Online(Session<'a, A, S>),
/// }
///
/// impl<'a, A: MasterApplication, S: Completions> Link<'a, A, S> {
///     /// A connection identified by `identity` came up
///     fn connected(self, identity: Option<LinkIdentity>) -> Self {
///         match self {
///             Self::Offline(master) => Self::Online(master.begin_session(identity)),
///             online => online,
///         }
///     }
///
///     /// The peer went away
///     fn disconnected(self) -> Self {
///         match self {
///             Self::Online(session) => Self::Offline(session.end(EndReason::Disconnected)),
///             offline => offline,
///         }
///     }
/// }
/// ```
#[must_use = "dropping a session ends it"]
pub struct Session<'a, A: MasterApplication, S: Completions> {
    guard: Guard<'a, A, S>,
}

/// The master a [`Session`] holds, which ends the session as shut down if it's dropped
type Guard<'a, A, S> = DropGuard<&'a mut Master<A, S>, fn(&mut Master<A, S>)>;

impl<'a, A: MasterApplication, S: Completions> Session<'a, A, S> {
    /// Run the master's pending work at `now` and return the one thing to do next: write, handle
    /// input, read, or end the session. See the [module documentation](crate::driver) for what
    /// your I/O code does with each.
    pub fn poll(&mut self, now: Now) -> Action<'_, Master<A, S>> {
        token::poll(self.master(), now)
    }

    /// End the session for `reason` and return the master
    ///
    /// The queued requests fail, as does the task in progress unless its final response was
    /// already processed. The associations and their polls stay for the next session.
    pub fn end(self, reason: EndReason) -> &'a mut Master<A, S> {
        let master = DropGuard::dismiss(self.guard);
        master.end_session(reason);
        master
    }

    /// Manage the master's associations, polls and decode level during the session
    pub fn manage(&mut self) -> Management<'_, A, S> {
        self.master().manage()
    }

    /// Read `request` from the outstation at `address`, delivering its measurements to the
    /// association's application
    pub fn read(
        &mut self,
        address: EndpointAddress,
        request: ReadRequest,
        done: S::Sink<Result<(), TaskError>>,
    ) -> Result<(), TaskError> {
        let task = SingleReadTask::Application(request, done);
        self.enqueue(address, Task::from(task).into())
    }

    /// Read `request`, delivering its measurements to `reader` instead of the application, and
    /// completing `done` with the reader if the read succeeds
    pub fn read_with<B: Into<Box<A::RequestReader>>>(
        &mut self,
        address: EndpointAddress,
        request: ReadRequest,
        reader: B,
        done: S::ReadSink<A::RequestReader>,
    ) -> Result<(), TaskError> {
        let task = SingleReadTask::Reader(request, reader.into(), done);
        self.enqueue(address, Task::from(task).into())
    }

    /// Send `request` with `function`, expecting an empty response
    pub fn expect_empty_response(
        &mut self,
        address: EndpointAddress,
        function: EmptyResponseFunction,
        request: Request,
        done: S::Sink<Result<(), TaskError>>,
    ) -> Result<(), TaskError> {
        let task = OneShot::new(EmptyResponseRequest::new(function, request), done);
        self.enqueue(address, Task::from(task).into())
    }

    /// Operate the controls of `headers` at the outstation at `address`, as `mode` says
    pub fn operate(
        &mut self,
        address: EndpointAddress,
        mode: CommandMode,
        headers: CommandHeaders,
        done: S::Sink<Result<(), CommandError>>,
    ) -> Result<(), TaskError> {
        let task = CommandTask::from_mode(mode, headers, done);
        self.enqueue(address, Task::from(task).into())
    }

    /// Operate with `DIRECT_OPERATE_NO_ACK`, which completes once it's written
    pub fn operate_no_ack(
        &mut self,
        address: EndpointAddress,
        headers: CommandHeaders,
        done: S::Sink<Result<(), TaskError>>,
    ) -> Result<(), TaskError> {
        let task = CommandNoAckTask::new(headers, done);
        self.enqueue(address, Task::from(task).into())
    }

    /// Cold restart the outstation at `address`, completing with the delay it says it needs
    pub fn cold_restart(
        &mut self,
        address: EndpointAddress,
        done: S::Sink<Result<Duration, TaskError>>,
    ) -> Result<(), TaskError> {
        let task = OneShot::new(RestartType::ColdRestart, done);
        self.enqueue(address, Task::from(task).into())
    }

    /// Warm restart the outstation at `address`, completing with the delay it says it needs
    pub fn warm_restart(
        &mut self,
        address: EndpointAddress,
        done: S::Sink<Result<Duration, TaskError>>,
    ) -> Result<(), TaskError> {
        let task = OneShot::new(RestartType::WarmRestart, done);
        self.enqueue(address, Task::from(task).into())
    }

    /// Synchronize the time of the outstation at `address` with `procedure`
    pub fn synchronize_time(
        &mut self,
        address: EndpointAddress,
        procedure: TimeSyncProcedure,
        done: S::Sink<Result<(), TimeSyncError>>,
    ) -> Result<(), TaskError> {
        let task = PendingTimeSync::user(procedure, done);
        self.enqueue(address, task.into())
    }

    /// Write the analog input dead-bands of `headers` to the outstation at `address`
    pub fn write_dead_bands(
        &mut self,
        address: EndpointAddress,
        headers: Vec<DeadBandHeader>,
        done: S::Sink<Result<(), TaskError>>,
    ) -> Result<(), TaskError> {
        let task = OneShot::new(DeadBandsRequest::new(headers), done);
        self.enqueue(address, Task::from(task).into())
    }

    /// Send a link status request, which completes when the link answers
    pub fn check_link_status(
        &mut self,
        address: EndpointAddress,
        done: S::Sink<Result<(), TaskError>>,
    ) -> Result<(), TaskError> {
        self.enqueue(address, Task::LinkStatus(Some(done)).into())
    }

    /// Get the key that authenticates `credentials` at the outstation at `address`, for opening
    /// files
    pub fn get_file_auth_key(
        &mut self,
        address: EndpointAddress,
        credentials: FileCredentials,
        done: S::Sink<Result<AuthKey, FileError>>,
    ) -> Result<(), TaskError> {
        let task = OneShot::new(AuthFileRequest { credentials }, done);
        self.enqueue(address, Task::from(task).into())
    }

    /// Open a file at the outstation at `address`
    pub fn open_file(
        &mut self,
        address: EndpointAddress,
        request: OpenFileRequest,
        done: S::Sink<Result<OpenFile, FileError>>,
    ) -> Result<(), TaskError> {
        let task = OneShot::new(request, done);
        self.enqueue(address, Task::from(task).into())
    }

    /// Write `block_data` as block `block_number` of the open file `handle` at the outstation at
    /// `address`
    ///
    /// If the outstation answers with an error status, [`FileErrorKind::BadStatus`], it has closed
    /// the file and the file's contents are undefined: don't write more blocks to it or close it.
    /// After any other failure the file may still be open, and [`Self::close_file`] releases it.
    ///
    /// [`FileErrorKind::BadStatus`]: crate::master::FileErrorKind::BadStatus
    pub fn write_file_block(
        &mut self,
        address: EndpointAddress,
        handle: FileHandle,
        block_number: BlockNumber,
        block_data: Vec<u8>,
        done: S::Sink<Result<(), FileError>>,
    ) -> Result<(), TaskError> {
        let request = WriteBlockRequest {
            handle,
            block_number,
            block_data,
        };
        self.enqueue(address, Task::from(OneShot::new(request, done)).into())
    }

    /// Close the open file `handle` at the outstation at `address`
    pub fn close_file(
        &mut self,
        address: EndpointAddress,
        handle: FileHandle,
        done: S::Sink<Result<(), FileError>>,
    ) -> Result<(), TaskError> {
        let task = OneShot::new(CloseFileRequest { handle }, done);
        self.enqueue(address, Task::from(task).into())
    }

    /// Get the information of the file at `file_path` at the outstation at `address`
    pub fn get_file_info(
        &mut self,
        address: EndpointAddress,
        file_path: String,
        done: S::Sink<Result<FileInfo, FileError>>,
    ) -> Result<(), TaskError> {
        let task = OneShot::new(GetFileInfoRequest::new(file_path), done);
        self.enqueue(address, Task::from(task).into())
    }

    /// Read the file at `path` into `reader`, which is told exactly once how the read ended
    pub fn read_file<B: Into<Box<A::FileReader>>>(
        &mut self,
        address: EndpointAddress,
        path: String,
        config: FileReadConfig,
        credentials: Option<FileCredentials>,
        reader: B,
    ) -> Result<(), TaskError> {
        // built before it's queued, so a refused read tells the reader why
        let reader = FileReaderType::user(reader.into());
        let task = FileReadTask::start(path, config, config.file_limit(), reader, credentials);
        self.enqueue(address, Task::from(task).into())
    }

    /// Read the listing of the directory at `path` and report it to `done`
    pub fn read_directory(
        &mut self,
        address: EndpointAddress,
        path: String,
        config: FileReadConfig,
        credentials: Option<FileCredentials>,
        done: S::Sink<Result<Vec<FileInfo>, FileError>>,
    ) -> Result<(), TaskError> {
        // built before it's queued, so a refused read tells `done` why
        let reader = FileReaderType::directory(done);
        let limit = config.directory_limit();
        let task = FileReadTask::start(path, config, limit, reader, credentials);
        self.enqueue(address, Task::from(task).into())
    }

    /// Queue a user request on the association with `address`, or complete it with why it's
    /// refused
    fn enqueue(
        &mut self,
        address: EndpointAddress,
        task: QueuedTask<A, S>,
    ) -> Result<(), TaskError> {
        self.master().associations.enqueue(address, task)
    }

    /// The master the session runs
    fn master(&mut self) -> &mut Master<A, S> {
        &mut self.guard
    }
}

/// What tests look at inside the master a session runs
#[cfg(test)]
impl<A: MasterApplication, S: Completions> Session<'_, A, S> {
    /// [`Master::formatting`]
    pub(crate) fn formatting(&self) -> (Option<(Option<usize>, Transmission)>, u8) {
        self.guard.formatting()
    }

    /// The buffer a transmission's fragment is formatted into, which its frames are formatted from
    pub(crate) fn tx_buffer(&mut self) -> &mut Buffer {
        &mut self.master().tx
    }

    /// The master's associations
    pub(crate) fn associations(&mut self) -> &mut AssociationMap<A, S> {
        &mut self.master().associations
    }
}

impl<A: MasterApplication, S: Completions> core::fmt::Debug for Session<'_, A, S> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Session").finish_non_exhaustive()
    }
}

impl<A: MasterApplication, S: Completions> core::fmt::Debug for Management<'_, A, S> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Management").finish_non_exhaustive()
    }
}

impl<A: MasterApplication, S: Completions> CoreOps for Master<A, S> {
    fn stack(&self) -> &Stack {
        &self.stack
    }

    /// The receive side logs in the span of the task in progress, if any
    fn parts(&mut self) -> (&mut Stack, &Span) {
        (&mut self.stack, self.phase.span())
    }

    /// After the last frame of a transmission, commit it, which starts the wait for a response,
    /// completes a command that expects none, or goes on from a confirm. While it has frames left,
    /// the next poll can offer only its next frame, since its request is already formatted
    fn frame_written(&mut self, now: Now) -> bool {
        self.phase.written(&mut self.associations, now)
    }

    /// Take the time, and do what the last task left for this entry: tell the requester of a
    /// time sync that failed to start, or count a periodic poll's next run or an automatic scan's
    /// retry
    fn enter(&mut self, now: Now) {
        self.associations.enter(now);
    }

    /// Have the receive side process the frames read so far, or run the task in progress, or
    /// start the next one: the next frame to write, or the deadline to wait until, which is a
    /// response's, or, when no task is due, the time the next one is. A task that failed here, or
    /// a time sync that failed to start, is due for another poll at once, which brings the time
    /// after the callbacks that reported it
    fn run(&mut self) -> PollOutcome {
        self.phase.poll(
            &mut self.tx,
            &mut self.stack,
            self.address,
            &mut self.associations,
        )
    }
}

impl<A: MasterApplication, S: Completions> Core for Master<A, S> {}

impl<'a, A: MasterApplication, S: Completions> Input<'a, Master<A, S>> {
    /// Process the fragment or link-layer message that arrived, at `now`, staging any answer for
    /// the next [`Session::poll`]
    ///
    /// Run the future to completion without racing it: dropping it once it has started drops the
    /// task in progress without reporting it. The master takes `now` when this is called, not
    /// when the future is first polled.
    pub fn handle(self, now: Now) -> impl Future<Output = ()> + 'a {
        let Master {
            phase,
            stack,
            parse_options,
            associations,
            ..
        } = self.into_core();
        associations.enter(now);
        let level = stack.level().application;
        phase.input(associations, stack.receiver(), *parse_options, level)
    }
}
