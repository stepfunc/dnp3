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
use core::net::SocketAddr;
use core::time::Duration;

use tracing::Span;

use super::phase::Phase;
use crate::app::parse::options::ParseOptions;
use crate::app::Period;
use crate::decode::DecodeLevel;
use crate::driver::token::{Core, Input, Output, Role};
use crate::link::parser::LinkIdentity;
use crate::link::{EndpointAddress, LinkRole};
use crate::link::{LinkErrorMode, LinkReadMode};
use crate::master::association::{AssociationConfig, AssociationMap};
use crate::master::association::{StreamMasterSetup, UdpMasterSetup};
use crate::master::completion::Completions;
use crate::master::error::TaskErrorDetail;
use crate::master::error::{AssociationError, AssociationErrorDetail, PollError};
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
use crate::phys::PhysAddr;
use crate::transport::reader::ReceiveConfig;
use crate::transport::reader::Stack;
#[cfg(test)]
use crate::transport::writer::Transmission;
use crate::transport::FragmentAddr;
use crate::util::buffer::Buffer;
use crate::util::clock::{MonotonicTime, Now};
use crate::util::end::EndReason;

/// Sans-I/O DNP3 master: the associations, their scheduler, the task in progress and its transmit
/// buffer, with the transport and link layers that carry what it sends and receives.
///
/// It has no clock: your I/O code passes the time into each call. Nor does it know how requesters
/// wait for their results: each request carries a sink of the family `S`, which the core
/// completes once, when the request ends. A request method that returns `Err(TaskError)` has
/// already completed the request's sink with that error, so the error needn't be reported again.
///
/// It starts when it's built, then communicates in sessions: [`Self::begin_session`], when a
/// connection is up, returns the [`Session`] that runs the master until the connection is gone. The
/// session polls the master and takes the user requests, and its end fails the task in progress
/// and the queued requests. Between sessions, and before the first, nothing is sent, read or
/// scheduled, while associations and polls can still be added and removed and their timers keep
/// running. A request that arrives meanwhile has no session to take it: [`Self::refusal`] says
/// what to complete it with.
///
/// Dropping the future of [`Input::handle`] while it awaits a callback drops the task in progress
/// without reporting it: its requester sees what a dropped sink reports, and the next poll runs
/// the scheduler. The outstation's core recovers with a warning and a reset instead.
pub struct Master<A: MasterApplication, S: Completions> {
    /// the latest time any call passed, at which a dropped session ends
    latest: MonotonicTime,
    phase: Phase<A, S>,
    tx: Buffer,
    stack: Stack,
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
    /// A master on a stream, such as TCP, TLS or a serial port, whose link layer treats a
    /// malformed frame as `error_mode` says and whose frames may span reads, with `config`'s
    /// address, buffers and parsing, and the associations of `setup` with their polls, whose
    /// timers start at `now`, logging nothing until [`Self::set_decode_level`]
    pub fn stream(
        config: &MasterConfig,
        setup: StreamMasterSetup<A, S>,
        error_mode: LinkErrorMode,
        now: MonotonicTime,
    ) -> Self {
        let associations = setup.into_associations(now);
        Self::build(config, ReceiveConfig::stream(error_mode), associations)
    }

    /// A master on a UDP socket, whose reads return whole datagrams, with a link layer that
    /// discards malformed frames, since any sender can send one, and treats frames that span
    /// datagrams as `read_mode` says, with `config`'s address, buffers and parsing, and the
    /// associations of `setup` with their polls, whose timers start at `now`, logging nothing
    /// until [`Self::set_decode_level`]
    pub fn udp(
        config: &MasterConfig,
        setup: UdpMasterSetup<A, S>,
        read_mode: LinkReadMode,
        now: MonotonicTime,
    ) -> Self {
        let associations = setup.into_associations(now);
        Self::build(config, ReceiveConfig::udp(read_mode), associations)
    }

    fn build(
        config: &MasterConfig,
        receive: ReceiveConfig,
        associations: AssociationMap<A, S>,
    ) -> Self {
        Self {
            latest: associations.now().monotonic,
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
    pub fn set_decode_level(&mut self, level: DecodeLevel) {
        self.stack.set_level(level);
    }

    /// The level [`Self::set_decode_level`] last set
    pub fn decode_level(&self) -> DecodeLevel {
        self.stack.level()
    }

    #[cfg(test)]
    pub(crate) fn associations(&mut self) -> &mut AssociationMap<A, S> {
        &mut self.associations
    }

    /// Start communicating once a connection is up at `now`, returning the session that runs the
    /// master until it ends. A session left open, as only a [`Session`] or an [`Ending`] that was
    /// forgotten rather than dropped leaves one, is ended first for [`EndReason::Disconnected`]:
    /// its task in progress and queued requests fail with `NoConnection`, and each association
    /// starts over. Poll deadlines and demands carry over from the session before, and the
    /// connection starts over: what was received and the reply to it are forgotten, and the
    /// transport sequence starts over.
    ///
    /// A stream connection identified by the link `identity` it received first starts with its
    /// header, which the first read arm processes as if it had been read then. A UDP master
    /// passes `None`, and delivers each datagram, the first included, with its sender through
    /// [`Read::received`](crate::driver::Read::received), since a header carries no socket
    /// address to reply to.
    pub fn begin_session(
        &mut self,
        identity: Option<LinkIdentity>,
        now: MonotonicTime,
    ) -> Session<'_, A, S> {
        // a session that already ended ends again without a change
        self.end_session(EndReason::Disconnected, now);
        self.stack
            .reset(identity.as_ref().map(LinkIdentity::header));
        Session {
            guard: DropGuard::new(self, Self::drop_session),
        }
    }

    /// The error to complete a request to the association with `address` with while no session is
    /// open: [`TaskErrorKind::AssociationRemoved`] if the master has no such association, as a
    /// session refuses it, and otherwise [`TaskErrorKind::NoConnection`]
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

    /// End the session of a dropped [`Session`] or [`Ending`] as shut down, at the latest time
    /// the master was given
    fn drop_session(&mut self) {
        self.end_session(EndReason::Shutdown, self.latest);
    }

    /// Fail the task in progress, if any, at `now`, as the session ends for `reason`
    fn fail_active(&mut self, reason: EndReason, now: MonotonicTime) {
        self.saw(now);
        let span = self.phase.span().clone();
        let _span = span.enter();
        // failing a task reads no wall time
        self.associations.enter(Now::new(now, None));
        self.phase.fail(&mut self.associations, reason.into());
    }

    /// End the session at `now` for `reason`: fail the task in progress, if [`Self::fail_active`]
    /// didn't, then each association's queued requests in the order they were queued, and start
    /// each association over for the next session. The associations and their polls stay
    fn end_session(&mut self, reason: EndReason, now: MonotonicTime) {
        self.fail_active(reason, now);
        self.associations.end_session(reason.into());
    }

    /// Note a time a call passed, which a dropped session ends at if it's the latest
    fn saw(&mut self, now: MonotonicTime) {
        self.latest = self.latest.max(now);
    }

    /// Add an association with the outstation at `address`, reached at `destination`, at `now`,
    /// unless the master has one with that address. The destination is the outstation's socket
    /// address on a master built by [`Self::udp`], and `None` on one built by [`Self::stream`],
    /// which has one peer: another fails with
    /// [`AssociationErrorKind::WrongDestination`](crate::master::AssociationErrorKind::WrongDestination).
    pub fn add_association(
        &mut self,
        address: EndpointAddress,
        destination: Option<SocketAddr>,
        config: AssociationConfig,
        app: A,
        now: MonotonicTime,
    ) -> Result<(), AssociationError> {
        self.saw(now);
        let destination = destination.map_or(PhysAddr::NONE, PhysAddr::from);
        if !self.stack.reaches(destination) {
            return Err(AssociationErrorDetail::WrongDestination(address).into());
        }
        let address = FragmentAddr {
            link: address,
            phys: destination,
        };
        self.associations.register(address, config, app, now)?;
        Ok(())
    }

    /// Add a poll to the association with `address` at `now`. A poll whose READ can't be formatted
    /// is disabled the first time it runs.
    pub fn add_poll(
        &mut self,
        address: EndpointAddress,
        request: ReadRequest,
        period: Period,
        now: MonotonicTime,
    ) -> Result<PollId, PollError> {
        self.saw(now);
        let request = PollRequest::from(request);
        let id = self
            .associations
            .add_poll(address, request, period, now)
            .map_err(PollErrorDetail::from)?;
        Ok(id)
    }

    /// Run the poll with `id` at `now`
    pub fn demand_poll(&mut self, id: PollId, now: MonotonicTime) -> Result<(), PollError> {
        self.saw(now);
        Ok(self.associations.demand_poll(id, now)?)
    }

    /// Remove the poll with `id`
    pub fn remove_poll(&mut self, id: PollId) -> Result<(), PollError> {
        Ok(self.associations.remove_poll(id)?)
    }

    /// Remove the association with `address`, failing its queued requests, and return its
    /// application, or `None` if the master has no such association. Before it returns, its task
    /// in progress, if any, fails, and a transmission for it that wasn't all written is dropped,
    /// so the next poll offers what comes next: bytes of it already partly written should be
    /// finished, or the stream ended, first. A request already written keeps its response window:
    /// the master starts no request until that outstation answers with a response or a link
    /// status reply, or sends a malformed fragment, or until the task's deadline, and delivers
    /// nothing the answer carries. Confirms of unsolicited responses, and link-layer replies,
    /// still go out meanwhile
    pub fn remove_association(&mut self, address: EndpointAddress) -> Option<A> {
        let app = self.associations.remove(address)?;
        self.phase.remove(address, &mut self.associations);
        Some(app)
    }

    /// The length of the fragment the transmission being sent carries, or none for a link status
    /// request, and how far its frames have got, if one is being sent, and the transport sequence
    /// number the next frame it formats takes
    #[cfg(test)]
    pub(crate) fn formatting(&self) -> (Option<(Option<usize>, Transmission)>, u8) {
        (self.phase.transmission(), self.stack.next_seq())
    }

    /// The buffer a transmission's fragment is formatted into, which its frames are formatted from
    #[cfg(test)]
    pub(crate) fn tx_buffer(&mut self) -> &mut Buffer {
        &mut self.tx
    }
}

/// A master's communication session, from [`Master::begin_session`] until it ends
///
/// It runs the master: [`Self::poll`] returns the tokens for its reads and writes, the user
/// requests go through it, and so can the master's own methods. It ends in one of three ways, each
/// of which fails the task in progress and then the queued requests, in the order they were
/// queued:
///
/// - [`Self::end`] with the reason the connection is gone, such as
///   [`EndReason::Disconnected`] for a peer that went away, handing the master back for the next
///   session.
/// - [`Self::fail_active`], which fails the task in progress first and returns an [`Ending`] that
///   ends the session with a reason of its own, which can depend on what the failed task's
///   callbacks did.
/// - Dropping it, the fallback for an I/O loop that is cancelled, such as one whose future is
///   dropped: the session ends as [`EndReason::Shutdown`] at the latest time any call passed the
///   master. The master can begin another session afterwards.
///
/// A loop that runs the master on its own, between sessions and during them, holds one or the
/// other:
///
/// ```
/// use dnp3_core::driver::{EndReason, LinkIdentity, MonotonicTime};
/// use dnp3_core::master::{Completions, Master, MasterApplication, Session};
///
/// enum Link<'a, A: MasterApplication, S: Completions> {
///     Offline(&'a mut Master<A, S>),
///     Online(Session<'a, A, S>),
/// }
///
/// impl<'a, A: MasterApplication, S: Completions> Link<'a, A, S> {
///     /// A connection identified by `identity` came up at `now`
///     fn connected(self, identity: Option<LinkIdentity>, now: MonotonicTime) -> Self {
///         match self {
///             Self::Offline(master) => Self::Online(master.begin_session(identity, now)),
///             online => online,
///         }
///     }
///
///     /// The peer went away at `now`
///     fn disconnected(self, now: MonotonicTime) -> Self {
///         match self {
///             Self::Online(session) => Self::Offline(session.end(EndReason::Disconnected, now)),
///             offline => offline,
///         }
///     }
/// }
/// ```
#[must_use = "dropping a session ends it"]
pub struct Session<'a, A: MasterApplication, S: Completions> {
    guard: Guard<'a, A, S>,
}

/// The master a [`Session`] or an [`Ending`] holds, which ends the session as shut down if it's
/// dropped
type Guard<'a, A, S> = DropGuard<&'a mut Master<A, S>, fn(&mut Master<A, S>)>;

/// A session whose task in progress failed, from [`Session::fail_active`], which can only end
///
/// [`Self::end`] fails the queued requests with its reason and hands the master back. Dropping it
/// ends the session as [`EndReason::Shutdown`], as dropping a [`Session`] does.
#[must_use = "dropping an ending session ends it as shut down"]
pub struct Ending<'a, A: MasterApplication, S: Completions> {
    guard: Guard<'a, A, S>,
}

impl<'a, A: MasterApplication, S: Completions> Session<'a, A, S> {
    /// Run the master's pending work at `now` and return what to do next: write, wait, or poll
    /// again. See the [module documentation](crate::driver) for what your I/O code does with each.
    /// A task that ends with nothing to send or wait for returns [`Output::Repoll`], after which
    /// the I/O loop polls again.
    pub fn poll(&mut self, now: Now) -> Output<'_, Master<A, S>> {
        <Master<A, S> as Core>::poll(self.master(), now)
    }

    /// End the session at `now` for `reason`: fail the task in progress, then each association's
    /// queued requests in the order they were queued, and start each association over for the
    /// next session. Returns the master, whose associations and polls stay
    pub fn end(self, reason: EndReason, now: MonotonicTime) -> &'a mut Master<A, S> {
        let master = DropGuard::dismiss(self.guard);
        master.end_session(reason, now);
        master
    }

    /// Fail the task in progress, if any, at `now`, as the session ends for `reason`, returning
    /// the session's ending, whose [`Ending::end`] fails the queued requests with a reason that
    /// can differ, as when the failed task's callbacks decide it
    pub fn fail_active(self, reason: EndReason, now: MonotonicTime) -> Ending<'a, A, S> {
        let mut guard = self.guard;
        guard.fail_active(reason, now);
        Ending { guard }
    }

    /// [`Master::add_association`]
    pub fn add_association(
        &mut self,
        address: EndpointAddress,
        destination: Option<SocketAddr>,
        config: AssociationConfig,
        app: A,
        now: MonotonicTime,
    ) -> Result<(), AssociationError> {
        self.master()
            .add_association(address, destination, config, app, now)
    }

    /// [`Master::remove_association`]
    pub fn remove_association(&mut self, address: EndpointAddress) -> Option<A> {
        self.master().remove_association(address)
    }

    /// [`Master::add_poll`]
    pub fn add_poll(
        &mut self,
        address: EndpointAddress,
        request: ReadRequest,
        period: Period,
        now: MonotonicTime,
    ) -> Result<PollId, PollError> {
        self.master().add_poll(address, request, period, now)
    }

    /// [`Master::demand_poll`]
    pub fn demand_poll(&mut self, id: PollId, now: MonotonicTime) -> Result<(), PollError> {
        self.master().demand_poll(id, now)
    }

    /// [`Master::remove_poll`]
    pub fn remove_poll(&mut self, id: PollId) -> Result<(), PollError> {
        self.master().remove_poll(id)
    }

    /// [`Master::set_decode_level`]
    pub fn set_decode_level(&mut self, level: DecodeLevel) {
        self.master().set_decode_level(level);
    }

    /// [`Master::decode_level`]
    pub fn decode_level(&self) -> DecodeLevel {
        self.guard.decode_level()
    }

    /// Read `request` from the outstation at `address`, delivering its measurements to the
    /// association's application
    pub fn read(
        &mut self,
        address: EndpointAddress,
        request: ReadRequest,
        done: S::Sink<Result<(), TaskError>>,
    ) -> Result<(), TaskError> {
        let task = SingleReadTask::new(request, done);
        self.enqueue(address, Task::from(task).into())
    }

    /// Read `request`, delivering its measurements to `reader` instead of the application. The
    /// task holds the reader boxed, so a large one doesn't make every request larger; a reader
    /// that is already boxed isn't boxed again
    pub fn read_with<B: Into<Box<A::RequestReader>>>(
        &mut self,
        address: EndpointAddress,
        request: ReadRequest,
        reader: B,
        done: S::Sink<Result<(), TaskError>>,
    ) -> Result<(), TaskError> {
        let task = SingleReadTask::new_with_custom_handler(request, reader.into(), done);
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

    /// Read the file at `path` into `reader`, which is told exactly once how the read ended. The
    /// task holds the reader boxed, so a large one doesn't make every request larger; a reader
    /// that is already boxed isn't boxed again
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

    /// Read the listing of the directory at `path`, which needs none of the application's file
    /// readers, and report it to `done`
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

    /// [`Master::tx_buffer`]
    pub(crate) fn tx_buffer(&mut self) -> &mut Buffer {
        self.master().tx_buffer()
    }

    /// [`Master::associations`]
    pub(crate) fn associations(&mut self) -> &mut AssociationMap<A, S> {
        self.master().associations()
    }
}

impl<'a, A: MasterApplication, S: Completions> Ending<'a, A, S> {
    /// End the session at `now` for `reason`: fail each association's queued requests in the
    /// order they were queued, and start each association over for the next session. Returns the
    /// master, whose associations and polls stay
    pub fn end(self, reason: EndReason, now: MonotonicTime) -> &'a mut Master<A, S> {
        let master = DropGuard::dismiss(self.guard);
        master.end_session(reason, now);
        master
    }
}

impl<A: MasterApplication, S: Completions> core::fmt::Debug for Session<'_, A, S> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Session").finish_non_exhaustive()
    }
}

impl<A: MasterApplication, S: Completions> core::fmt::Debug for Ending<'_, A, S> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Ending").finish_non_exhaustive()
    }
}

impl<A: MasterApplication, S: Completions> Core for Master<A, S> {
    fn stack(&self) -> &Stack {
        &self.stack
    }

    /// The read arm logs in the span of the task in progress, if any
    fn parts(&mut self) -> (&mut Stack, &Span) {
        (&mut self.stack, self.phase.span())
    }

    /// A master lends the tokens only through a [`Session`], so it always processes what is read
    fn online(&self) -> bool {
        true
    }

    /// After the last frame of a transmission, commit it, which starts the wait for a response,
    /// completes a command that expects none, or goes on from a confirm. While it has frames left,
    /// the next poll can offer only its next frame, since its request is already formatted
    fn frame_written(&mut self, now: Now) -> bool {
        self.saw(now.monotonic);
        self.phase.written(&mut self.associations, now)
    }

    /// Run the task in progress at `now`, or start the next one, returning an
    /// [`Output::Transmit`] borrow token with the next bytes to write, an [`Output::Wait`] token
    /// for the read arm with the deadline to wait on, or [`Output::Repoll`] when a task ended, or
    /// a time sync failed to start, without either. The read arm runs until it has input, the
    /// deadline passes if there is one, or a handle message needs the core. The deadline is a
    /// response's, or, when no task is due, the time the next one is.
    ///
    /// A transmission is formatted once, when it's first polled, and its frames one per poll. A
    /// link-layer reply goes on the wire before anything else: while one waits, a formatted
    /// transmission offers it first and doesn't format its first frame until it's written, so
    /// nothing the frame logs or numbers comes before the reply. A transmission that has started
    /// offers its next frame, or the same frame again if it wasn't written, before anything else.
    /// A task boundary is reported by a later poll once any transmission the core already owes,
    /// such as a confirm of an unsolicited response that arrived after the task ended, is sent.
    fn poll(&mut self, now: Now) -> Output<'_, Self> {
        self.saw(now.monotonic);
        self.associations.enter(now);
        let outcome = self
            .phase
            .poll(&mut self.tx, &mut self.stack, &mut self.associations);
        Output::new(self, outcome)
    }
}

impl<A: MasterApplication, S: Completions> Role for Master<A, S> {
    /// a task boundary with nothing to send or wait for
    type Boundary = ();
}

impl<'a, A: MasterApplication, S: Completions> Input<'a, Master<A, S>> {
    /// Process the fragment or link-layer message that arrived at `now`, staging any confirm or
    /// request to be returned by the next [`Session::poll`]. Input comes only out of the read
    /// arm, which yields it only during a session, while no transmission is staged.
    ///
    /// What the input logs goes in the span of the task in progress, if any. The input is taken
    /// and parsed when the future is first polled, so dropping the future before then leaves it
    /// ready. A task that ended before it stays for a later poll to report with
    /// [`Output::Repoll`], once any confirm the input stages is sent. Dropping the future while it
    /// awaits a callback drops the task in progress without reporting it.
    ///
    /// The core takes `now` when this is called, not when the future is first polled. It's not an
    /// `async fn`, which would keep `now` in its future for as long as it runs.
    pub fn handle(self, now: Now) -> impl Future<Output = ()> + 'a {
        let Master {
            latest,
            phase,
            stack,
            parse_options,
            associations,
            ..
        } = self.into_core();
        *latest = (*latest).max(now.monotonic);
        associations.enter(now);
        let level = stack.level().application;
        phase.input(associations, stack.receiver(), *parse_options, level)
    }
}
