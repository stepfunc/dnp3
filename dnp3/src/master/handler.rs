// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::time::{Duration, SystemTime};

use crate::app::*;

use crate::app::parse::options::ParseOptions;
use crate::decode::DecodeLevel;
use crate::link::EndpointAddress;
use crate::master::association::{AssociationCallbacks, AssociationConfig};
use crate::master::build_task;
use crate::master::error::{AssociationError, CommandError, PollError, TaskError, TimeSyncError};
use crate::master::messages::{AssociationMsg, AssociationMsgType, MasterMsg, Message};
use crate::master::poll::{PollHandle, PollMsg};
use crate::master::promise::Promise;
use crate::master::request::{CommandHeaders, CommandMode, ReadRequest, TimeSyncProcedure};
use crate::master::tasks::file::open::OpenFileRequest;
use crate::master::tasks::restart::RestartType;
use crate::master::tasks::QueuedTask;
use crate::master::{
    AuthKey, BlockNumber, DeadBandHeader, DirReadConfig, FileCredentials, FileError, FileHandle,
    FileInfo, FileMode, FileReadConfig, FileReader, OpenFile, ReadHandler, Request,
};
use crate::phys::PhysAddr;
use crate::transport::FragmentAddr;
use crate::util::channel::{RequestReceiver, RequestSender};
use crate::util::lifecycle::Enabled;

/// Handle to a master task on a stream-based channel (TCP, TLS or serial)
///
/// Clones control the same task. The task shuts down when every clone, and every
/// [`AssociationHandle`] and [`PollHandle`] made from it, has been dropped.
#[derive(Debug, Clone)]
pub struct MasterChannel {
    inner: Channel,
}

/// Handle to a master task on a UDP channel
///
/// Like [`MasterChannel`], except that each association also names the outstation's UDP address.
#[derive(Debug, Clone)]
pub struct UdpMasterChannel {
    inner: Channel,
}

/// Handle used to make requests against a particular outstation associated with the master channel
#[derive(Clone, Debug)]
pub struct AssociationHandle {
    address: EndpointAddress,
    channel: Channel,
}

/// Protocol settings of a master: its address, buffer sizes and parsing options
#[derive(Copy, Clone, Debug)]
pub struct MasterConfig {
    pub(crate) master_address: EndpointAddress,
    pub(crate) tx_buffer_size: BufferSize<249, 2048>,
    pub(crate) rx_buffer_size: BufferSize<2048, 2048>,
    pub(crate) parse_zero_length_strings: bool,
}

impl MasterConfig {
    /// Create a configuration with default buffer sizes
    pub fn new(master_address: EndpointAddress) -> Self {
        Self {
            master_address,
            tx_buffer_size: BufferSize::default(),
            rx_buffer_size: BufferSize::default(),
            parse_zero_length_strings: false,
        }
    }

    /// Size of the buffer requests are written to (default: 2048)
    #[must_use]
    pub fn tx_buffer_size(self, value: BufferSize<249, 2048>) -> Self {
        Self {
            tx_buffer_size: value,
            ..self
        }
    }

    /// Size of the buffer responses are assembled in (default: 2048)
    #[must_use]
    pub fn rx_buffer_size(self, value: BufferSize<2048, 2048>) -> Self {
        Self {
            rx_buffer_size: value,
            ..self
        }
    }

    /// Parse zero-length octet strings, such as g110v0, instead of rejecting them (default: false)
    ///
    /// Off by default because accepting them makes resource exhaustion easier.
    #[must_use]
    pub fn parse_zero_length_strings(self, value: bool) -> Self {
        Self {
            parse_zero_length_strings: value,
            ..self
        }
    }

    pub(crate) fn parse_options(&self) -> ParseOptions {
        ParseOptions {
            parse_zero_length_strings: self.parse_zero_length_strings,
        }
    }
}

/// Settings of a master channel: the master's protocol settings plus those of the task that runs it
#[derive(Copy, Clone, Debug)]
pub struct MasterChannelConfig {
    pub(crate) master: MasterConfig,
    pub(crate) decode_level: DecodeLevel,
    pub(crate) request_queue_size: NonZeroUsize,
}

impl MasterChannelConfig {
    /// Create a configuration with no decoding and the default request queue size
    pub fn new(master: MasterConfig) -> Self {
        Self {
            master,
            decode_level: DecodeLevel::nothing(),
            request_queue_size: crate::util::channel::DEFAULT_QUEUE_SIZE,
        }
    }

    /// What the master logs of the messages it sends and receives (default: nothing)
    #[must_use]
    pub fn decode_level(self, value: DecodeLevel) -> Self {
        Self {
            decode_level: value,
            ..self
        }
    }

    /// How many requests the channel's queue holds, at most what Tokio supports (default: 16)
    ///
    /// A Rust caller waits for space in a full queue. The bindings can't wait, so they fail the
    /// request with `TooManyRequests` instead.
    #[must_use]
    pub fn request_queue_size(self, value: NonZeroUsize) -> Self {
        Self {
            request_queue_size: value,
            ..self
        }
    }
}

/// The queue to a master task that both kinds of channel, and the handles made from them, share
#[derive(Debug, Clone)]
pub(crate) struct Channel {
    pub(crate) sender: RequestSender<Message>,
}

impl Channel {
    /// Create a channel and the queue its task receives from, holding `queue_size` requests
    pub(crate) fn create(queue_size: NonZeroUsize) -> (Self, RequestReceiver<Message>) {
        let (sender, receiver) = crate::util::channel::request_queue(queue_size);
        (Self { sender }, receiver)
    }

    pub(crate) fn shutdown(&self) {
        self.sender.shutdown();
    }

    pub(crate) async fn enable(&self) -> Result<(), Shutdown> {
        self.send_master_message(MasterMsg::EnableCommunication(Enabled::Yes))
            .await
    }

    pub(crate) async fn disable(&self) -> Result<(), Shutdown> {
        self.send_master_message(MasterMsg::EnableCommunication(Enabled::No))
            .await
    }

    async fn set_decode_level(&self, decode_level: DecodeLevel) -> Result<(), Shutdown> {
        self.send_master_message(MasterMsg::SetDecodeLevel(decode_level))
            .await
    }

    pub(crate) async fn get_decode_level(&self) -> Result<DecodeLevel, Shutdown> {
        let (promise, rx) = Promise::one_shot();
        self.send_master_message(MasterMsg::GetDecodeLevel(promise))
            .await?;
        self.sender.reply(rx).await
    }

    async fn add_association(
        &self,
        address: FragmentAddr,
        config: AssociationConfig,
        callbacks: AssociationCallbacks,
    ) -> Result<AssociationHandle, AssociationError> {
        let (promise, rx) = Promise::one_shot();
        self.send_master_message(MasterMsg::AddAssociation(
            address, config, callbacks, promise,
        ))
        .await?;
        self.sender
            .reply(rx)
            .await
            .map(|_| AssociationHandle::new(address.link, self.clone()))
    }

    pub(crate) async fn remove_association(
        &self,
        address: EndpointAddress,
    ) -> Result<(), Shutdown> {
        self.send_master_message(MasterMsg::RemoveAssociation(address))
            .await
    }

    async fn send_master_message(&self, msg: MasterMsg) -> Result<(), Shutdown> {
        self.sender.send(Message::Master(msg)).await
    }

    async fn send_association_message(
        &self,
        address: EndpointAddress,
        msg: AssociationMsgType,
    ) -> Result<(), Shutdown> {
        self.sender
            .send(Message::Association(AssociationMsg {
                address,
                details: msg,
            }))
            .await
    }
}

impl MasterChannel {
    /// Create a channel and the queue its task receives from, holding `queue_size` requests
    pub(crate) fn create(queue_size: NonZeroUsize) -> (Self, RequestReceiver<Message>) {
        let (inner, rx) = Channel::create(queue_size);
        (Self { inner }, rx)
    }

    pub(crate) fn inner(&self) -> &Channel {
        &self.inner
    }

    /// Shut down the master task
    ///
    /// The task observes the request at its next wait: for a request queue, a timer, or the
    /// physical layer. A callback in progress completes first, and a request that overlaps this call
    /// can still complete. Requests still queued or waiting when the task observes it fail with
    /// [`Shutdown`], as does any later request. Calling it again, or after the task has ended, does
    /// nothing.
    ///
    /// Dropping every clone of the handle has the same effect. A Rust caller that holds a pending
    /// request future which has already been given a slot in the queue, and neither polls nor
    /// drops it, delays the task's exit until it does.
    ///
    /// This covers protocol shutdown only. When the Tokio runtime itself shuts down, it drops the
    /// task at its next yield, including inside a user callback that is awaiting.
    pub fn shutdown(&self) {
        self.inner.shutdown();
    }

    /// Enable communications
    pub async fn enable(&self) -> Result<(), Shutdown> {
        self.inner.enable().await
    }

    /// Disable communications
    pub async fn disable(&self) -> Result<(), Shutdown> {
        self.inner.disable().await
    }

    /// Set the decoding level used by this master
    pub async fn set_decode_level(&self, decode_level: DecodeLevel) -> Result<(), Shutdown> {
        self.inner.set_decode_level(decode_level).await
    }

    /// Get the current decoding level used by this master
    pub async fn get_decode_level(&self) -> Result<DecodeLevel, Shutdown> {
        self.inner.get_decode_level().await
    }

    /// Add an association
    ///
    /// * `address` is the DNP3 link-layer address of the outstation
    /// * `config` controls the behavior of the master for this outstation
    /// * the handlers receive the association's measurements and events
    pub async fn add_association(
        &self,
        address: EndpointAddress,
        config: AssociationConfig,
        read_handler: Box<dyn ReadHandler>,
        assoc_handler: Box<dyn AssociationHandler>,
        assoc_information: Box<dyn AssociationInformation>,
    ) -> Result<AssociationHandle, AssociationError> {
        let address = FragmentAddr {
            link: address,
            phys: PhysAddr::None,
        };
        let callbacks = AssociationCallbacks::new(read_handler, assoc_handler, assoc_information);
        self.inner.add_association(address, config, callbacks).await
    }

    /// Remove an association
    ///
    /// * `address` is the DNP3 link-layer address of the outstation
    pub async fn remove_association(&self, address: EndpointAddress) -> Result<(), Shutdown> {
        self.inner.remove_association(address).await
    }
}

impl UdpMasterChannel {
    /// Create a channel and the queue its task receives from, holding `queue_size` requests
    pub(crate) fn create(queue_size: NonZeroUsize) -> (Self, RequestReceiver<Message>) {
        let (inner, rx) = Channel::create(queue_size);
        (Self { inner }, rx)
    }

    pub(crate) fn inner(&self) -> &Channel {
        &self.inner
    }

    /// Shut down the master task, as [`MasterChannel::shutdown`] does
    pub fn shutdown(&self) {
        self.inner.shutdown();
    }

    /// Enable communications
    pub async fn enable(&self) -> Result<(), Shutdown> {
        self.inner.enable().await
    }

    /// Disable communications
    pub async fn disable(&self) -> Result<(), Shutdown> {
        self.inner.disable().await
    }

    /// Set the decoding level used by this master
    pub async fn set_decode_level(&self, decode_level: DecodeLevel) -> Result<(), Shutdown> {
        self.inner.set_decode_level(decode_level).await
    }

    /// Get the current decoding level used by this master
    pub async fn get_decode_level(&self) -> Result<DecodeLevel, Shutdown> {
        self.inner.get_decode_level().await
    }

    /// Add an association
    ///
    /// * `address` is the DNP3 link-layer address of the outstation
    /// * `destination` is the IP address and port of the outstation
    /// * `config` controls the behavior of the master for this outstation
    /// * the handlers receive the association's measurements and events
    pub async fn add_association(
        &self,
        address: EndpointAddress,
        destination: SocketAddr,
        config: AssociationConfig,
        read_handler: Box<dyn ReadHandler>,
        assoc_handler: Box<dyn AssociationHandler>,
        assoc_information: Box<dyn AssociationInformation>,
    ) -> Result<AssociationHandle, AssociationError> {
        let address = FragmentAddr {
            link: address,
            phys: PhysAddr::Udp(destination),
        };
        let callbacks = AssociationCallbacks::new(read_handler, assoc_handler, assoc_information);
        self.inner.add_association(address, config, callbacks).await
    }

    /// Remove an association
    ///
    /// * `address` is the DNP3 link-layer address of the outstation
    pub async fn remove_association(&self, address: EndpointAddress) -> Result<(), Shutdown> {
        self.inner.remove_association(address).await
    }
}

impl AssociationHandle {
    pub(crate) fn new(address: EndpointAddress, channel: Channel) -> Self {
        Self { address, channel }
    }

    /// retrieve the outstation address of the association
    pub fn address(&self) -> EndpointAddress {
        self.address
    }

    /// Add a poll to the association
    /// * `request` defines what data is being requested
    /// * `period` defines how often the READ operation is performed; a period under 1 ms is
    ///   treated as 1 ms
    pub async fn add_poll(
        &self,
        request: ReadRequest,
        period: Duration,
    ) -> Result<PollHandle, PollError> {
        let (promise, rx) = Promise::one_shot();
        // the message carries no handle: a handle left in a queue the task can't drain would keep
        // the task alive after every other handle is dropped
        self.send_poll_message(PollMsg::AddPoll(request, period, promise))
            .await?;
        let id = self.channel.sender.reply(rx).await?;
        Ok(PollHandle::new(self.clone(), id))
    }

    /// Remove the association from the master
    pub async fn remove(self) -> Result<(), Shutdown> {
        self.channel.remove_association(self.address).await
    }

    /// Perform an asynchronous READ request
    ///
    /// If successful, the [ReadHandler] will process the received measurement data
    pub async fn read(&self, request: ReadRequest) -> Result<(), TaskError> {
        let (promise, rx) = Promise::one_shot();
        self.queue(build_task::read(request, promise)).await?;
        self.channel.sender.reply(rx).await
    }

    /// Perform an asynchronous request with the specified function code and object headers
    ///
    /// This is useful for constructing various types of WRITE and FREEZE operations where
    /// an empty response is expected from the outstation, and the only indication of success
    /// are bits in IIN.2
    ///
    /// The request is sent with whatever function code is given. Reads go through
    /// [`AssociationHandle::read`] with a [`ReadRequest`], which can't carry values.
    pub async fn send_and_expect_empty_response(
        &self,
        function: FunctionCode,
        request: Request,
    ) -> Result<(), TaskError> {
        let (promise, rx) = Promise::one_shot();
        self.queue(build_task::empty_response(function, request, promise))
            .await?;
        self.channel.sender.reply(rx).await
    }

    /// Perform an asynchronous READ request with a custom read handler
    ///
    /// If successful, the custom [ReadHandler] will process the received measurement data
    pub async fn read_with_handler(
        &self,
        request: ReadRequest,
        handler: Box<dyn ReadHandler>,
    ) -> Result<(), TaskError> {
        let (promise, rx) = Promise::one_shot();
        self.queue(build_task::read_with_handler(request, handler, promise))
            .await?;
        self.channel.sender.reply(rx).await
    }

    /// Perform an asynchronous operate request
    ///
    /// The actual function code used depends on the value of the [CommandMode].
    pub async fn operate(
        &self,
        mode: CommandMode,
        headers: CommandHeaders,
    ) -> Result<(), CommandError> {
        let (promise, rx) = Promise::one_shot();
        self.queue(build_task::operate(mode, headers, promise))
            .await?;
        self.channel.sender.reply(rx).await
    }

    /// Perform an asynchronous `DIRECT_OPERATE_NO_ACK` (function code 0x06) request
    ///
    /// The outstation never responds to this function code, even on error. The returned future
    /// completes successfully once the request has been written to the transport. Success does
    /// NOT mean that the outstation received, accepted, or executed the command, and gives no
    /// guarantee about the order or rate at which the outstation can process commands.
    pub async fn operate_no_ack(&self, headers: CommandHeaders) -> Result<(), TaskError> {
        let (promise, rx) = Promise::one_shot();
        self.queue(build_task::operate_no_ack(headers, promise))
            .await?;
        self.channel.sender.reply(rx).await
    }

    /// Perform a WARM_RESTART operation
    ///
    /// Returns the delay from the outstation's response as a [Duration]
    pub async fn warm_restart(&self) -> Result<Duration, TaskError> {
        self.restart(RestartType::WarmRestart).await
    }

    /// Perform a COLD_RESTART operation
    ///
    /// Returns the delay from the outstation's response as a [Duration]
    pub async fn cold_restart(&self) -> Result<Duration, TaskError> {
        self.restart(RestartType::ColdRestart).await
    }

    async fn restart(&self, restart_type: RestartType) -> Result<Duration, TaskError> {
        let (promise, rx) = Promise::one_shot();
        self.queue(build_task::restart(restart_type, promise))
            .await?;
        self.channel.sender.reply(rx).await
    }

    /// Perform the specified time synchronization operation
    pub async fn synchronize_time(
        &self,
        procedure: TimeSyncProcedure,
    ) -> Result<(), TimeSyncError> {
        let (promise, rx) = Promise::one_shot();
        self.queue(build_task::synchronize_time(procedure, promise))
            .await?;
        self.channel.sender.reply(rx).await
    }

    /// Perform write one or more headers of analog input dead-bands to the outstation
    pub async fn write_dead_bands(&self, headers: Vec<DeadBandHeader>) -> Result<(), TaskError> {
        let (promise, rx) = Promise::one_shot();
        self.queue(build_task::write_dead_bands(headers, promise))
            .await?;
        self.channel.sender.reply(rx).await
    }

    /// Trigger the master to issue a REQUEST_LINK_STATUS function in advance of the link status timeout
    ///
    /// This function is provided for testing purposes. Using the configured link status timeout
    /// is the preferred so that the master automatically issues these requests.
    ///
    /// If the link answers with something other than the expected `LINK_STATUS`, this returns a
    /// [`TaskError`] even though the link may still be alive.
    pub async fn check_link_status(&self) -> Result<(), TaskError> {
        let (promise, rx) = Promise::one_shot();
        self.queue(build_task::check_link_status(promise)).await?;
        self.channel.sender.reply(rx).await
    }

    /// Obtain an [`AuthKey`] from the outstation which may then be used to open the file.
    pub async fn get_file_auth_key(
        &self,
        credentials: FileCredentials,
    ) -> Result<AuthKey, FileError> {
        let (promise, rx) = Promise::one_shot();
        self.queue(build_task::get_file_auth_key(credentials, promise))
            .await?;
        self.channel.sender.reply(rx).await
    }

    /// Open a file on the outstation with the requested parameters
    pub async fn open_file<T: ToString>(
        &self,
        file_name: T,
        auth_key: AuthKey,
        permissions: Permissions,
        file_size: u32,
        file_mode: FileMode,
        max_block_size: u16,
    ) -> Result<OpenFile, FileError> {
        let (promise, rx) = Promise::one_shot();
        let request = OpenFileRequest {
            file_name: file_name.to_string(),
            auth_key,
            permissions,
            file_size,
            file_mode,
            max_block_size,
        };
        self.queue(build_task::open_file(request, promise)).await?;
        self.channel.sender.reply(rx).await
    }

    /// Write a file block to the outstation
    pub async fn write_file_block(
        &self,
        handle: FileHandle,
        block_number: BlockNumber,
        block_data: Vec<u8>,
    ) -> Result<(), FileError> {
        let (promise, rx) = Promise::one_shot();
        let task = build_task::write_file_block(handle, block_number, block_data, promise);
        self.queue(task).await?;
        self.channel.sender.reply(rx).await
    }

    /// Close a file on the outstation
    pub async fn close_file(&self, handle: FileHandle) -> Result<(), FileError> {
        let (promise, rx) = Promise::one_shot();
        self.queue(build_task::close_file(handle, promise)).await?;
        self.channel.sender.reply(rx).await
    }

    /// Start an operation to READ a file from the outstation using a [`FileReader`] to receive data
    pub async fn read_file<T: ToString>(
        &self,
        remote_file_path: T,
        config: FileReadConfig,
        reader: Box<dyn FileReader>,
        credentials: Option<FileCredentials>,
    ) -> Result<(), Shutdown> {
        let path = remote_file_path.to_string();
        self.queue(build_task::read_file(path, config, reader, credentials))
            .await
    }

    /// Read a file directory
    ///
    /// The returned result is the source of truth for the read. Entries that fail to parse after
    /// the transfer completes return a [`FileError`], while [`AssociationInformation`] may still
    /// report the [`TaskType::FileRead`] task as a success.
    pub async fn read_directory<T: ToString>(
        &self,
        dir_path: T,
        config: DirReadConfig,
        credentials: Option<FileCredentials>,
    ) -> Result<Vec<FileInfo>, FileError> {
        let (promise, rx) = Promise::one_shot();
        let path = dir_path.to_string();
        self.queue(build_task::read_directory(
            path,
            config,
            credentials,
            promise,
        ))
        .await?;
        self.channel.sender.reply(rx).await
    }

    /// Get information about a file
    pub async fn get_file_info<T: ToString>(&self, file_path: T) -> Result<FileInfo, FileError> {
        let (promise, rx) = Promise::one_shot();
        self.queue(build_task::get_file_info(file_path.to_string(), promise))
            .await?;
        self.channel.sender.reply(rx).await
    }

    /// Queue a task, as the tests do to reach tasks the public API doesn't expose directly
    #[cfg(test)]
    pub(crate) async fn send_task(
        &self,
        task: impl Into<crate::master::tasks::Task>,
    ) -> Result<(), Shutdown> {
        self.queue(task.into()).await
    }

    /// Queue a task that isn't ready to send as is, as the tests do
    #[cfg(test)]
    pub(crate) async fn queue_task(&self, task: QueuedTask) -> Result<(), Shutdown> {
        self.queue(task).await
    }

    async fn queue(&self, task: impl Into<QueuedTask>) -> Result<(), Shutdown> {
        self.channel
            .sender
            .send(build_task::message(self.address, task))
            .await
    }

    pub(crate) async fn send_poll_message(&self, msg: PollMsg) -> Result<(), Shutdown> {
        self.channel
            .send_association_message(self.address, AssociationMsgType::Poll(msg))
            .await
    }
}

/// Task types used in [`AssociationInformation`]
#[cfg_attr(not(feature = "ffi"), non_exhaustive)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TaskType {
    /// User-defined read request
    UserRead,
    /// Periodic poll task
    PeriodicPoll,
    /// Startup integrity scan
    StartupIntegrity,
    /// Automatic event scan caused by the event class IIN bits (IIN1.1 - IIN1.3) indicating that events are available
    AutoEventScan,
    /// Command request
    ///
    /// For `DIRECT_OPERATE_NO_ACK` (function code 0x06), success only means that the request
    /// was written to the transport, since the outstation never responds.
    Command,
    /// Clear `RESTART` IIN bit
    ClearRestartBit,
    /// Enable unsolicited startup request
    EnableUnsolicited,
    /// Disable unsolicited startup request
    DisableUnsolicited,
    /// Time synchronisation task
    TimeSync,
    /// Cold or warm restart task
    Restart,
    /// Write dead-bands
    WriteDeadBands,
    /// Generic task which
    GenericEmptyResponse(FunctionCode),
    /// Read a file or directory from the outstation
    ///
    /// The task fails when a response from the outstation ends the transfer: an unsuccessful OPEN
    /// status, an authentication key of 0, an unexpected object variation, or an unexpected block
    /// number. When the master ends the transfer itself, because the [`FileReader`] aborted it or
    /// the file exceeded the configured maximum size, that doesn't by itself fail the task.
    ///
    /// Success therefore doesn't mean that the transfer succeeded. The [`FileReader`] is the source
    /// of truth for the transfer.
    FileRead,
    /// Send username/password and get back an auth key
    FileAuth,
    /// Open a file on the outstation
    FileOpen,
    /// Write a file block
    FileWriteBlock,
    /// Close a file on the outstation
    FileClose,
    /// Get information about a file
    GetFileInfo,
}

/// callbacks associated with a single master to outstation association
pub trait AssociationHandler: Send + Sync {
    /// Retrieve the system time used for time synchronization
    fn get_current_time(&self) -> Option<Timestamp> {
        Timestamp::try_from_system_time(SystemTime::now())
    }
}

/// Informational callbacks that can be used to monitor master communication
/// to a particular outstation. Useful for assessing communication health.
pub trait AssociationInformation: Send + Sync {
    /// Called when a new task is started
    fn task_start(&mut self, _task_type: TaskType, _fc: FunctionCode, _seq: Sequence) {}
    /// Called when a task successfully completes
    ///
    /// For [`TaskType::FileRead`], this doesn't mean that the transfer succeeded. See its
    /// documentation.
    fn task_success(&mut self, _task_type: TaskType, _fc: FunctionCode, _seq: Sequence) {}
    /// Called when a task fails
    ///
    /// This can run while the master is shutting down, so it must not wait for another
    /// unfinished request on the same channel.
    fn task_fail(&mut self, _task_type: TaskType, _error: TaskError) {}

    /// Called when an unsolicited response is processed, or when it duplicates the last one
    /// processed (`is_duplicate`). Unsolicited responses that the master discards without
    /// confirming, because they're invalid or arrive before the startup procedure completes,
    /// aren't reported
    fn unsolicited_response(&mut self, _is_duplicate: bool, _seq: Sequence) {}
}
