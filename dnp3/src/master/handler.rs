// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::net::SocketAddr;
use std::time::{Duration, SystemTime};

use crate::app::*;

use crate::decode::DecodeLevel;
use crate::link::EndpointAddress;
use crate::master::association::{AssociationCallbacks, AssociationConfig};
use crate::master::error::{
    AssociationError, AssociationErrorKind, CommandError, PollError, TaskError, TimeSyncError,
};
use crate::master::messages::{AssociationMsg, AssociationMsgType, MasterMsg, Message};
use crate::master::poll::{PollHandle, PollMsg};
use crate::master::promise::Promise;
use crate::master::request::{CommandHeaders, CommandMode, ReadRequest, TimeSyncProcedure};
use crate::master::tasks::command::CommandTask;
use crate::master::tasks::command_no_ack::CommandNoAckTask;
use crate::master::tasks::deadbands::DeadBandsRequest;
use crate::master::tasks::empty_response::EmptyResponseRequest;
use crate::master::tasks::file::authenticate::AuthFileRequest;
use crate::master::tasks::file::close::CloseFileRequest;
use crate::master::tasks::file::directory::DirectoryReader;
use crate::master::tasks::file::get_info::GetFileInfoRequest;
use crate::master::tasks::file::open::OpenFileRequest;
use crate::master::tasks::file::read::{FileReadTask, FileReaderType};
use crate::master::tasks::file::write_block::WriteBlockRequest;
use crate::master::tasks::read::SingleReadTask;
use crate::master::tasks::restart::RestartType;
use crate::master::tasks::time::PendingTimeSync;
use crate::master::tasks::{OneShot, QueuedTask, Task};
use crate::master::{
    AuthKey, BlockNumber, DeadBandHeader, DirReadConfig, FileCredentials, FileError, FileHandle,
    FileInfo, FileMode, FileReadConfig, FileReader, OpenFile, ReadHandler, Request,
};
use crate::phys::PhysAddr;
use crate::transport::FragmentAddr;
use crate::util::channel::{RequestReceiver, RequestSender};
use crate::util::lifecycle::Enabled;

/// Master channels may be Udp or of a "stream" type such as TCP
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum MasterChannelType {
    /// UDP aka datagram based
    Udp,
    /// Stream-oriented e.g. TCP
    Stream,
}

/// Handle to a master communication channel. This handle controls
/// a task running on the Tokio Runtime.
///
/// It provides a uniform API for all the various types of communication channels supported
/// by the library.
#[derive(Debug, Clone)]
pub struct MasterChannel {
    channel_type: MasterChannelType,
    sender: RequestSender<Message>,
}

/// Handle used to make requests against a particular outstation associated with the master channel
#[derive(Clone, Debug)]
pub struct AssociationHandle {
    address: EndpointAddress,
    master: MasterChannel,
}

/// Configuration for a MasterChannel that is independent of the physical layer
#[derive(Copy, Clone, Debug)]
#[cfg_attr(
    feature = "serialization",
    derive(serde::Serialize, serde::Deserialize)
)]
pub struct MasterChannelConfig {
    /// Local DNP3 master address
    pub master_address: EndpointAddress,
    /// Decode-level for DNP3 objects
    #[cfg_attr(feature = "serialization", serde(default))]
    pub decode_level: DecodeLevel,
    /// TX buffer size
    ///
    /// Must be at least 249.
    #[cfg_attr(feature = "serialization", serde(default))]
    pub tx_buffer_size: BufferSize<249, 2048>,
    /// RX buffer size
    ///
    /// Must be at least 2048.
    #[cfg_attr(feature = "serialization", serde(default))]
    pub rx_buffer_size: BufferSize<2048, 2048>,
}

impl MasterChannelConfig {
    /// Create a configuration with default buffer sizes and no decoding
    pub fn new(master_address: EndpointAddress) -> Self {
        Self {
            master_address,
            decode_level: DecodeLevel::nothing(),
            tx_buffer_size: BufferSize::default(),
            rx_buffer_size: BufferSize::default(),
        }
    }
}

impl MasterChannel {
    /// Create a channel and the queue its task receives from
    pub(crate) fn create(channel_type: MasterChannelType) -> (Self, RequestReceiver<Message>) {
        let (sender, receiver) = crate::util::channel::request_queue();
        let channel = Self {
            sender,
            channel_type,
        };
        (channel, receiver)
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
        self.sender.shutdown();
    }

    /// FFI only: true once the channel was shut down or its task stopped accepting requests
    #[doc(hidden)]
    #[cfg(feature = "ffi")]
    pub fn is_shutdown_or_closed(&self) -> bool {
        self.sender.is_shutdown_or_closed()
    }

    /// enable communications
    pub async fn enable(&self) -> Result<(), Shutdown> {
        self.send_master_message(MasterMsg::EnableCommunication(Enabled::Yes))
            .await?;
        Ok(())
    }

    /// disable communications
    pub async fn disable(&self) -> Result<(), Shutdown> {
        self.send_master_message(MasterMsg::EnableCommunication(Enabled::No))
            .await?;
        Ok(())
    }

    /// Set the decoding level used by this master
    pub async fn set_decode_level(&self, decode_level: DecodeLevel) -> Result<(), Shutdown> {
        self.send_master_message(MasterMsg::SetDecodeLevel(decode_level))
            .await?;
        Ok(())
    }

    /// Get the current decoding level used by this master
    pub async fn get_decode_level(&self) -> Result<DecodeLevel, Shutdown> {
        let (promise, rx) = Promise::one_shot();
        self.send_master_message(MasterMsg::GetDecodeLevel(promise))
            .await?;
        self.sender.reply(rx).await
    }

    fn assert_channel_type(&self, required: MasterChannelType) -> Result<(), AssociationError> {
        if self.channel_type == required {
            Ok(())
        } else {
            Err(AssociationErrorKind::WrongChannelType {
                actual: self.channel_type,
                required,
            }
            .into())
        }
    }

    /// Create a new association on any stream-based channel (TCP, TLS, serial)
    ///
    /// * `address` is the DNP3 link-layer address of the outstation
    /// * `config` controls the behavior of the master for this outstation
    /// * `handler` is a callback trait invoked when events occur for this outstation
    pub async fn add_association(
        &self,
        address: EndpointAddress,
        config: AssociationConfig,
        read_handler: Box<dyn ReadHandler>,
        assoc_handler: Box<dyn AssociationHandler>,
        assoc_information: Box<dyn AssociationInformation>,
    ) -> Result<AssociationHandle, AssociationError> {
        self.assert_channel_type(MasterChannelType::Stream)?;

        let (promise, rx) = Promise::one_shot();
        let addr = FragmentAddr {
            link: address,
            phys: PhysAddr::None,
        };
        self.send_master_message(MasterMsg::AddAssociation(
            addr,
            config,
            AssociationCallbacks::new(read_handler, assoc_handler, assoc_information),
            promise,
        ))
        .await?;
        self.sender
            .reply(rx)
            .await
            .map(|_| AssociationHandle::new(address, self.clone()))
    }

    /// Create a new association on a UDP-based channel.
    ///
    /// * `address` is the DNP3 link-layer address of the outstation
    /// * `destination` is IP address and port of the outstation
    /// * `config` controls the behavior of the master for this outstation
    /// * `handler` is a callback trait invoked when events occur for this outstation
    pub async fn add_udp_association(
        &self,
        address: EndpointAddress,
        destination: SocketAddr,
        config: AssociationConfig,
        read_handler: Box<dyn ReadHandler>,
        assoc_handler: Box<dyn AssociationHandler>,
        assoc_information: Box<dyn AssociationInformation>,
    ) -> Result<AssociationHandle, AssociationError> {
        self.assert_channel_type(MasterChannelType::Udp)?;

        let (promise, rx) = Promise::one_shot();
        let addr = FragmentAddr {
            link: address,
            phys: PhysAddr::Udp(destination),
        };
        self.send_master_message(MasterMsg::AddAssociation(
            addr,
            config,
            AssociationCallbacks::new(read_handler, assoc_handler, assoc_information),
            promise,
        ))
        .await?;
        self.sender
            .reply(rx)
            .await
            .map(|_| AssociationHandle::new(address, self.clone()))
    }

    /// Remove an association
    /// * `address` is the DNP3 link-layer address of the outstation
    pub async fn remove_association(&self, address: EndpointAddress) -> Result<(), Shutdown> {
        self.send_master_message(MasterMsg::RemoveAssociation(address))
            .await?;
        Ok(())
    }

    async fn send_master_message(&self, msg: MasterMsg) -> Result<(), Shutdown> {
        self.sender.send(Message::Master(msg)).await?;
        Ok(())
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

impl AssociationHandle {
    /// constructor only used in the FFI
    #[doc(hidden)]
    #[cfg(feature = "ffi")]
    pub fn create(address: EndpointAddress, master: MasterChannel) -> Self {
        Self::new(address, master)
    }

    pub(crate) fn new(address: EndpointAddress, master: MasterChannel) -> Self {
        Self { address, master }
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
        let id = self.master.sender.reply(rx).await?;
        Ok(PollHandle::new(self.clone(), id))
    }

    /// Remove the association from the master
    pub async fn remove(self) -> Result<(), Shutdown> {
        self.master
            .send_master_message(MasterMsg::RemoveAssociation(self.address))
            .await?;
        Ok(())
    }

    /// Perform an asynchronous READ request
    ///
    /// If successful, the [ReadHandler] will process the received measurement data
    pub async fn read(&self, request: ReadRequest) -> Result<(), TaskError> {
        let (promise, rx) = Promise::one_shot();
        let task = SingleReadTask::new(request, promise);
        self.send_task(task).await?;
        self.master.sender.reply(rx).await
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
        let task = OneShot::new(EmptyResponseRequest::new(function, request), promise);
        self.send_task(task).await?;
        self.master.sender.reply(rx).await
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
        let task = SingleReadTask::new_with_custom_handler(request, handler, promise);
        self.send_task(task).await?;
        self.master.sender.reply(rx).await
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
        let task = CommandTask::from_mode(mode, headers, promise);
        self.send_task(task).await?;
        self.master.sender.reply(rx).await
    }

    /// Perform an asynchronous `DIRECT_OPERATE_NO_ACK` (function code 0x06) request
    ///
    /// The outstation never responds to this function code, even on error. The returned future
    /// completes successfully once the request has been written to the transport. Success does
    /// NOT mean that the outstation received, accepted, or executed the command, and gives no
    /// guarantee about the order or rate at which the outstation can process commands.
    pub async fn operate_no_ack(&self, headers: CommandHeaders) -> Result<(), TaskError> {
        let (promise, rx) = Promise::one_shot();
        self.send_task(CommandNoAckTask::new(headers, promise))
            .await?;
        self.master.sender.reply(rx).await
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
        let task = OneShot::new(restart_type, promise);
        self.send_task(task).await?;
        self.master.sender.reply(rx).await
    }

    /// Perform the specified time synchronization operation
    pub async fn synchronize_time(
        &self,
        procedure: TimeSyncProcedure,
    ) -> Result<(), TimeSyncError> {
        let (promise, rx) = Promise::one_shot();
        self.queue_task(PendingTimeSync::user(procedure, promise).into())
            .await?;
        self.master.sender.reply(rx).await
    }

    /// Perform write one or more headers of analog input dead-bands to the outstation
    pub async fn write_dead_bands(&self, headers: Vec<DeadBandHeader>) -> Result<(), TaskError> {
        let (promise, rx) = Promise::one_shot();
        let task = OneShot::new(DeadBandsRequest::new(headers), promise);
        self.send_task(task).await?;
        self.master.sender.reply(rx).await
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
        self.send_task(Task::LinkStatus(promise)).await?;
        self.master.sender.reply(rx).await
    }

    /// Obtain an [`AuthKey`] from the outstation which may then be used to open the file.
    pub async fn get_file_auth_key(
        &self,
        credentials: FileCredentials,
    ) -> Result<AuthKey, FileError> {
        let (promise, rx) = Promise::one_shot();

        let task = OneShot::new(AuthFileRequest { credentials }, promise);

        self.send_task(task).await?;
        self.master.sender.reply(rx).await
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
            file_size,
            file_mode,
            permissions,
            max_block_size,
        };
        let task = OneShot::new(request, promise);

        self.send_task(task).await?;
        self.master.sender.reply(rx).await
    }

    /// Write a file block to the outstation
    pub async fn write_file_block(
        &self,
        handle: FileHandle,
        block_number: BlockNumber,
        block_data: Vec<u8>,
    ) -> Result<(), FileError> {
        let (promise, rx) = Promise::one_shot();

        let request = WriteBlockRequest {
            handle,
            block_number,
            block_data,
        };
        let task = OneShot::new(request, promise);

        self.send_task(task).await?;
        self.master.sender.reply(rx).await
    }

    /// Close a file on the outstation
    pub async fn close_file(&self, handle: FileHandle) -> Result<(), FileError> {
        let (promise, rx) = Promise::one_shot();

        let task = OneShot::new(CloseFileRequest { handle }, promise);

        self.send_task(task).await?;
        self.master.sender.reply(rx).await
    }

    /// Start an operation to READ a file from the outstation using a [`FileReader`] to receive data
    pub async fn read_file<T: ToString>(
        &self,
        remote_file_path: T,
        config: FileReadConfig,
        reader: Box<dyn FileReader>,
        credentials: Option<FileCredentials>,
    ) -> Result<(), Shutdown> {
        let task = FileReadTask::start(
            remote_file_path.to_string(),
            config,
            FileReaderType::from_reader(reader),
            credentials,
        );
        self.send_task(task).await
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
        let reader = Box::new(DirectoryReader::new(promise));
        self.read_file(dir_path, config.into(), reader, credentials)
            .await?;
        self.master.sender.reply(rx).await
    }

    /// Get information about a file
    pub async fn get_file_info<T: ToString>(&self, file_path: T) -> Result<FileInfo, FileError> {
        let (promise, reply) = Promise::one_shot();
        let task = OneShot::new(GetFileInfoRequest::new(file_path.to_string()), promise);
        self.send_task(task).await?;
        self.master.sender.reply(reply).await
    }

    pub(crate) async fn send_task<T: Into<Task>>(&self, task: T) -> Result<(), Shutdown> {
        self.queue_task(QueuedTask::Ready(task.into())).await
    }

    pub(crate) async fn queue_task(&self, task: QueuedTask) -> Result<(), Shutdown> {
        self.master
            .send_association_message(self.address, AssociationMsgType::QueueTask(task))
            .await
    }

    pub(crate) async fn send_poll_message(&self, msg: PollMsg) -> Result<(), Shutdown> {
        self.master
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
