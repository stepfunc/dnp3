// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::master::poll::PollMsg;
use crate::master::AssociationConfig;
use crate::master::CommandHeaders;
use crate::master::CommandMode;
use crate::master::MasterApplication;
use crate::master::MasterConfig;
use crate::master::PollHandle;
use crate::master::ReadRequest;
use crate::master::TimeSyncProcedure;
use dnp3_core::driver::PhysAddr;
use dnp3_core::master::PollId;
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::time::Duration;

use crate::app::*;

use crate::decode::DecodeLevel;
use crate::link::EndpointAddress;
use crate::master::messages::{MasterMsg, Message, RequestMsg};
use crate::master::promise::Promise;
use crate::master::{AssociationError, CommandError, PollError, TaskError, TimeSyncError};
use crate::master::{
    AuthKey, BlockNumber, DeadBandHeader, FileCredentials, FileError, FileHandle, FileInfo,
    FileReadConfig, OpenFile, OpenMode, Request,
};
use crate::phys::DEFAULT_WRITE_TIMEOUT;
use crate::util::channel::{RequestReceiver, RequestSender};
use dnp3_core::master::OpenFileRequest;

/// Handle to a master task on a stream-based channel (TCP, TLS or serial)
///
/// Every association of the master has an application of type `A`. Clones control the same task.
/// The task shuts down when every clone, and every [`AssociationHandle`] and [`PollHandle`] made
/// from it, has been dropped.
pub struct MasterChannel<A: MasterApplication> {
    inner: Channel<A>,
}

/// Handle to a master task on a UDP channel
///
/// Like [`MasterChannel`], except that each association also names the outstation's UDP address.
pub struct UdpMasterChannel<A: MasterApplication> {
    inner: Channel<A>,
}

/// Handle used to make requests against a particular outstation associated with the master channel
pub struct AssociationHandle<A: MasterApplication> {
    address: EndpointAddress,
    channel: Channel<A>,
}

// written out, since a derive would require `A: Clone`
impl<A: MasterApplication> Clone for MasterChannel<A> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

impl<A: MasterApplication> Clone for UdpMasterChannel<A> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

impl<A: MasterApplication> Clone for AssociationHandle<A> {
    fn clone(&self) -> Self {
        Self {
            address: self.address,
            channel: self.channel.clone(),
        }
    }
}

impl<A: MasterApplication> std::fmt::Debug for MasterChannel<A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MasterChannel")
            .field("inner", &self.inner)
            .finish()
    }
}

impl<A: MasterApplication> std::fmt::Debug for UdpMasterChannel<A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UdpMasterChannel")
            .field("inner", &self.inner)
            .finish()
    }
}

impl<A: MasterApplication> std::fmt::Debug for AssociationHandle<A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AssociationHandle")
            .field("address", &self.address)
            .field("channel", &self.channel)
            .finish()
    }
}

/// Settings of a master channel: the master's protocol settings plus those of the task that runs it
#[derive(Copy, Clone, Debug)]
pub struct MasterChannelConfig {
    pub(crate) master: MasterConfig,
    pub(crate) decode_level: DecodeLevel,
    pub(crate) request_queue_size: NonZeroUsize,
    pub(crate) write_timeout: Period,
}

impl MasterChannelConfig {
    /// Create a configuration with no decoding, the default request queue size and the default
    /// write timeout
    pub fn new(master: MasterConfig) -> Self {
        Self {
            master,
            decode_level: DecodeLevel::nothing(),
            request_queue_size: crate::util::channel::DEFAULT_QUEUE_SIZE,
            write_timeout: DEFAULT_WRITE_TIMEOUT,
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

    /// How long the master waits for one write to the channel to complete (default: 30 seconds)
    ///
    /// A write takes this long only when the peer has stopped reading, or a serial line has
    /// stalled. It then fails, which ends the session as any I/O failure does: a channel that
    /// reconnects retries as it does after one, and the channel of a connection that a master
    /// server accepted ends for good.
    #[must_use]
    pub fn write_timeout(self, value: Period) -> Self {
        Self {
            write_timeout: value,
            ..self
        }
    }
}

/// The queue to a master task that both kinds of channel, and the handles made from them, share
pub(crate) struct Channel<A: MasterApplication> {
    pub(crate) sender: RequestSender<Message<A>>,
}

impl<A: MasterApplication> Clone for Channel<A> {
    fn clone(&self) -> Self {
        Self {
            sender: self.sender.clone(),
        }
    }
}

impl<A: MasterApplication> std::fmt::Debug for Channel<A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Channel")
            .field("sender", &self.sender)
            .finish()
    }
}

impl<A: MasterApplication> Channel<A> {
    /// Create a channel and the queue its task receives from, holding `queue_size` requests
    pub(crate) fn create(queue_size: NonZeroUsize) -> (Self, RequestReceiver<Message<A>>) {
        let (sender, receiver) = crate::util::channel::request_queue(queue_size);
        (Self { sender }, receiver)
    }

    pub(crate) fn shutdown(&self) {
        self.sender.control().shutdown();
    }

    pub(crate) fn enable(&self) {
        self.sender.control().enable();
    }

    pub(crate) fn disable(&self) {
        self.sender.control().disable();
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
        address: EndpointAddress,
        destination: PhysAddr,
        config: AssociationConfig,
        app: A,
    ) -> Result<AssociationHandle<A>, AssociationError> {
        let (promise, rx) = Promise::one_shot();
        self.send_master_message(MasterMsg::AddAssociation(
            address,
            destination,
            config,
            Box::new(app),
            promise,
        ))
        .await?;
        self.sender
            .reply(rx)
            .await
            .map(|_| AssociationHandle::new(address, self.clone()))
    }

    pub(crate) async fn remove_association(
        &self,
        address: EndpointAddress,
    ) -> Result<(), Shutdown> {
        self.send_master_message(MasterMsg::RemoveAssociation(address))
            .await
    }

    pub(crate) async fn send_poll_message(&self, msg: PollMsg) -> Result<(), Shutdown> {
        self.sender.send(Message::Poll(msg)).await
    }

    async fn send_master_message(&self, msg: MasterMsg<A>) -> Result<(), Shutdown> {
        self.sender.send(Message::Master(msg)).await
    }
}

impl<A: MasterApplication> MasterChannel<A> {
    /// Create a channel and the queue its task receives from, holding `queue_size` requests
    pub(crate) fn create(queue_size: NonZeroUsize) -> (Self, RequestReceiver<Message<A>>) {
        let (inner, rx) = Channel::create(queue_size);
        (Self { inner }, rx)
    }

    pub(crate) fn inner(&self) -> &Channel<A> {
        &self.inner
    }

    /// Shut down the master task
    ///
    /// The task observes the request at its next wait: for a request queue, a timer, or the
    /// physical layer. A callback in progress completes first, and a request that overlaps this call
    /// can still complete. Requests still queued or waiting when the task observes it fail with
    /// [`Shutdown`], as does any later request. Shutdown is final: [`Self::enable`] and
    /// [`Self::disable`] do nothing afterwards. Calling it again, or after the task has ended,
    /// does nothing.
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
    ///
    /// A master starts disabled. Once enabled, its task connects, or opens its serial port, and
    /// runs the master until it's disabled or shut down. The call returns without waiting for the
    /// task, and does nothing if the master is enabled already or was shut down.
    ///
    /// A request that the master takes while its TCP or TLS client is still connecting fails
    /// with [`TaskErrorKind::NoConnection`](crate::master::TaskErrorKind::NoConnection) instead of
    /// waiting for the connection, so one made right after this call can fail: to be sure a
    /// request runs, wait for [`ClientState::Connected`](crate::tcp::ClientState::Connected). A
    /// serial port opens at once, so there the same request runs, and the channel of a connection
    /// that a master server accepted is connected already.
    pub fn enable(&self) {
        self.inner.enable();
    }

    /// Disable communications
    ///
    /// Ends whatever the master is doing when this is called: a session, a connection attempt, or
    /// the wait before the next one. The task observes it at its next wait, after any application
    /// callback that is running, closes the connection, and fails the requests in progress, except
    /// one whose final response, or the fragment its read handler aborted a read on, was
    /// processed and only awaits its confirm, which keeps that response's outcome. It then waits
    /// to be enabled, so `disable()` followed by `enable()` always reconnects, while `enable()`
    /// followed by `disable()` before the task has seen either starts nothing.
    ///
    /// The channel of a connection that a master server accepted is the exception: it has that
    /// one connection, so a disable that stops its session ends it for good, and its later calls
    /// fail with [`Shutdown`].
    ///
    /// The call returns without waiting for the task, and does nothing if the master is disabled
    /// already or was shut down. It isn't ordered with requests made through other calls: a
    /// request made just before it can still fail.
    pub fn disable(&self) {
        self.inner.disable();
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
    /// * `app` receives the association's measurements and events
    pub async fn add_association(
        &self,
        address: EndpointAddress,
        config: AssociationConfig,
        app: A,
    ) -> Result<AssociationHandle<A>, AssociationError> {
        self.inner
            .add_association(address, PhysAddr::NONE, config, app)
            .await
    }

    /// Remove an association
    ///
    /// * `address` is the DNP3 link-layer address of the outstation
    pub async fn remove_association(&self, address: EndpointAddress) -> Result<(), Shutdown> {
        self.inner.remove_association(address).await
    }
}

impl<A: MasterApplication> UdpMasterChannel<A> {
    /// Create a channel and the queue its task receives from, holding `queue_size` requests
    pub(crate) fn create(queue_size: NonZeroUsize) -> (Self, RequestReceiver<Message<A>>) {
        let (inner, rx) = Channel::create(queue_size);
        (Self { inner }, rx)
    }

    pub(crate) fn inner(&self) -> &Channel<A> {
        &self.inner
    }

    /// Shut down the master task, as [`MasterChannel::shutdown`] does
    pub fn shutdown(&self) {
        self.inner.shutdown();
    }

    /// Enable communications, as [`MasterChannel::enable`] does: the task binds its socket, and
    /// a request made right after this call runs
    pub fn enable(&self) {
        self.inner.enable();
    }

    /// Disable communications, as [`MasterChannel::disable`] does
    pub fn disable(&self) {
        self.inner.disable();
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
    /// * `app` receives the association's measurements and events
    pub async fn add_association(
        &self,
        address: EndpointAddress,
        destination: SocketAddr,
        config: AssociationConfig,
        app: A,
    ) -> Result<AssociationHandle<A>, AssociationError> {
        self.inner
            .add_association(address, PhysAddr::from(destination), config, app)
            .await
    }

    /// Remove an association
    ///
    /// * `address` is the DNP3 link-layer address of the outstation
    pub async fn remove_association(&self, address: EndpointAddress) -> Result<(), Shutdown> {
        self.inner.remove_association(address).await
    }
}

impl<A: MasterApplication> AssociationHandle<A> {
    pub(crate) fn new(address: EndpointAddress, channel: Channel<A>) -> Self {
        Self { address, channel }
    }

    /// retrieve the outstation address of the association
    pub fn address(&self) -> EndpointAddress {
        self.address
    }

    /// Add a poll to the association
    /// * `request` defines what data is being requested
    /// * `period` defines how often the READ operation is performed
    ///
    /// A poll whose request doesn't fit in the master's transmit buffer fails the first time it runs
    /// and is never run again.
    pub async fn add_poll(
        &self,
        request: ReadRequest,
        period: Period,
    ) -> Result<PollHandle<A>, PollError> {
        let (promise, rx) = Promise::one_shot();
        // the message carries no handle: a handle left in a queue the task can't drain would keep
        // the task alive after every other handle is dropped
        self.channel
            .send_poll_message(PollMsg::Add(self.address, request, period, promise))
            .await?;
        let id = self.channel.sender.reply(rx).await?;
        Ok(self.poll(id))
    }

    /// A handle to the poll with `id`, one of this association's
    pub(crate) fn poll(&self, id: PollId) -> PollHandle<A> {
        PollHandle::new(self.channel.clone(), id)
    }

    /// Remove the association from the master
    pub async fn remove(self) -> Result<(), Shutdown> {
        self.channel.remove_association(self.address).await
    }

    /// Perform an asynchronous READ request
    ///
    /// The association's application receives the measurements
    pub async fn read(&self, request: ReadRequest) -> Result<(), TaskError> {
        let (promise, rx) = Promise::one_shot();
        self.send_request(RequestMsg::Read(request, promise))
            .await?;
        self.channel.sender.reply(rx).await
    }

    /// Perform an asynchronous request with the specified function code and object headers
    ///
    /// This is useful for constructing various types of WRITE and FREEZE operations where
    /// an empty response is expected from the outstation, and the only indication of success
    /// are bits in IIN.2
    ///
    /// The function code must be one whose response is empty, such as WRITE or a freeze: the
    /// master fails a request with another, without sending it, with an error of the kind
    /// `TaskErrorKind::BadEncoding`. Reads go through [`AssociationHandle::read`] with a
    /// [`ReadRequest`], which can't carry values.
    pub async fn send_and_expect_empty_response(
        &self,
        function: FunctionCode,
        request: Request,
    ) -> Result<(), TaskError> {
        let (promise, rx) = Promise::one_shot();
        self.send_request(RequestMsg::ExpectEmptyResponse(function, request, promise))
            .await?;
        self.channel.sender.reply(rx).await
    }

    /// Perform an asynchronous READ request whose measurements go to `reader` instead of the
    /// association's application, returning the reader when the read succeeds
    ///
    /// When it returns `Ok`, every callback of the read has run and the master no longer holds
    /// the reader. If the read fails, the reader is dropped before this returns. The application
    /// still receives the task's `on_` notifications.
    ///
    /// The master passes the response to the reader one fragment at a time, each at most
    /// [`MasterConfig::rx_buffer_size`] bytes, and doesn't limit the number of fragments: the
    /// outstation decides when the response ends. So a reader that collects values needs a limit
    /// of its own. Once it's reached, end the read from [`ReadHandler::end_fragment`](crate::master::ReadHandler::end_fragment), which fails
    /// it with [`TaskErrorKind::ReadAborted`] rather than returning part of the response:
    ///
    /// ```no_run
    /// use dnp3::app::measurement::AnalogInput;
    /// use dnp3::app::ResponseHeader;
    /// use dnp3::master::*;
    ///
    /// /// Collects the analog inputs of a read, up to a limit
    /// struct CollectAnalogs {
    ///     limit: usize,
    ///     values: Vec<(u16, AnalogInput)>,
    ///     exceeded: bool,
    /// }
    ///
    /// impl ReadHandler for CollectAnalogs {
    ///     fn handle_analog_input(
    ///         &mut self,
    ///         _info: HeaderInfo,
    ///         iter: &mut dyn Iterator<Item = (AnalogInput, u16)>,
    ///     ) {
    ///         for (value, index) in iter {
    ///             if self.values.len() == self.limit {
    ///                 self.exceeded = true;
    ///                 return;
    ///             }
    ///             self.values.push((index, value));
    ///         }
    ///     }
    ///
    ///     async fn end_fragment(&mut self, _: ReadType, _: ResponseHeader) -> ReadAction {
    ///         if self.exceeded {
    ///             ReadAction::Abort
    ///         } else {
    ///             ReadAction::Continue
    ///         }
    ///     }
    /// }
    ///
    /// struct App;
    ///
    /// impl ReadHandler for App {}
    ///
    /// impl MasterApplication for App {
    ///     type RequestReader = CollectAnalogs;
    ///     type FileReader = NoReader;
    /// }
    ///
    /// async fn read_analogs(
    ///     association: &AssociationHandle<App>,
    ///     limit: usize,
    /// ) -> Result<Vec<(u16, AnalogInput)>, TaskError> {
    ///     let reader = CollectAnalogs {
    ///         limit,
    ///         values: Vec::new(),
    ///         exceeded: false,
    ///     };
    ///     let request = ReadRequest::new().add_classes(Classes::class0());
    ///     let reader = association.read_with(request, reader).await?;
    ///     Ok(reader.values)
    /// }
    /// ```
    ///
    /// [`MasterConfig::rx_buffer_size`]: crate::master::MasterConfig::rx_buffer_size
    /// [`TaskErrorKind::ReadAborted`]: crate::master::TaskErrorKind::ReadAborted
    pub async fn read_with(
        &self,
        request: ReadRequest,
        reader: A::RequestReader,
    ) -> Result<A::RequestReader, TaskError> {
        let (promise, rx) = Promise::one_shot();
        self.send_request(RequestMsg::ReadWith(request, Box::new(reader), promise))
            .await?;
        self.channel.sender.reply(rx).await.map(|reader| *reader)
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
        self.send_request(RequestMsg::Operate(mode, headers, promise))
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
        self.send_request(RequestMsg::OperateNoAck(headers, promise))
            .await?;
        self.channel.sender.reply(rx).await
    }

    /// Perform a WARM_RESTART operation
    ///
    /// Returns the delay from the outstation's response as a [Duration]
    pub async fn warm_restart(&self) -> Result<Duration, TaskError> {
        let (promise, rx) = Promise::one_shot();
        self.send_request(RequestMsg::WarmRestart(promise)).await?;
        self.channel.sender.reply(rx).await
    }

    /// Perform a COLD_RESTART operation
    ///
    /// Returns the delay from the outstation's response as a [Duration]
    pub async fn cold_restart(&self) -> Result<Duration, TaskError> {
        let (promise, rx) = Promise::one_shot();
        self.send_request(RequestMsg::ColdRestart(promise)).await?;
        self.channel.sender.reply(rx).await
    }

    /// Perform the specified time synchronization operation
    pub async fn synchronize_time(
        &self,
        procedure: TimeSyncProcedure,
    ) -> Result<(), TimeSyncError> {
        let (promise, rx) = Promise::one_shot();
        self.send_request(RequestMsg::SynchronizeTime(procedure, promise))
            .await?;
        self.channel.sender.reply(rx).await
    }

    /// Perform write one or more headers of analog input dead-bands to the outstation
    pub async fn write_dead_bands(&self, headers: Vec<DeadBandHeader>) -> Result<(), TaskError> {
        let (promise, rx) = Promise::one_shot();
        self.send_request(RequestMsg::WriteDeadBands(headers, promise))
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
        self.send_request(RequestMsg::CheckLinkStatus(promise))
            .await?;
        self.channel.sender.reply(rx).await
    }

    /// Obtain an [`AuthKey`] from the outstation which may then be used to open the file.
    pub async fn get_file_auth_key(
        &self,
        credentials: FileCredentials,
    ) -> Result<AuthKey, FileError> {
        let (promise, rx) = Promise::one_shot();
        self.send_request(RequestMsg::GetFileAuthKey(credentials, promise))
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
        file_mode: OpenMode,
        max_block_size: u16,
    ) -> Result<OpenFile, FileError> {
        let (promise, rx) = Promise::one_shot();
        let request = OpenFileRequest::new(file_name.to_string(), file_mode)
            .auth_key(auth_key)
            .permissions(permissions)
            .file_size(file_size)
            .max_block_size(max_block_size);
        self.send_request(RequestMsg::OpenFile(request, promise))
            .await?;
        self.channel.sender.reply(rx).await
    }

    /// Write a file block to the outstation
    ///
    /// If the outstation answers with an error status, [`FileErrorKind::BadStatus`], it has closed
    /// the file and the file's contents are undefined: don't write more blocks to it or close it.
    /// After any other failure the file may still be open, and [`Self::close_file`] releases it.
    ///
    /// [`FileErrorKind::BadStatus`]: crate::master::FileErrorKind::BadStatus
    pub async fn write_file_block(
        &self,
        handle: FileHandle,
        block_number: BlockNumber,
        block_data: Vec<u8>,
    ) -> Result<(), FileError> {
        let (promise, rx) = Promise::one_shot();
        let request = RequestMsg::WriteFileBlock(handle, block_number, block_data, promise);
        self.send_request(request).await?;
        self.channel.sender.reply(rx).await
    }

    /// Close a file on the outstation
    pub async fn close_file(&self, handle: FileHandle) -> Result<(), FileError> {
        let (promise, rx) = Promise::one_shot();
        self.send_request(RequestMsg::CloseFile(handle, promise))
            .await?;
        self.channel.sender.reply(rx).await
    }

    /// Queue a READ of a file from the outstation, whose data goes to `reader`
    ///
    /// `Ok` means the read was queued, not that it finished: the reader's
    /// [`FileReader::completed`] or [`FileReader::aborted`] reports how it ends. A reader that
    /// keeps the file in memory should set [`FileReadConfig::max_file_size`], since a file's size
    /// is unlimited by default.
    ///
    /// [`FileReader::completed`]: crate::master::FileReader::completed
    /// [`FileReader::aborted`]: crate::master::FileReader::aborted
    /// [`FileReadConfig::max_file_size`]: crate::master::FileReadConfig::max_file_size
    pub async fn read_file<T: ToString>(
        &self,
        remote_file_path: T,
        config: FileReadConfig,
        reader: A::FileReader,
        credentials: Option<FileCredentials>,
    ) -> Result<(), Shutdown> {
        let path = remote_file_path.to_string();
        // armed before waiting for room, so a call cancelled while it waits still tells the
        // reader. A call dropped before its first poll drops the reader untold
        let request = RequestMsg::read_file(path, config, credentials, reader);
        self.send_request(request).await
    }

    /// Read a file directory
    ///
    /// The returned result is the source of truth for the read. Entries that fail to parse after
    /// the transfer completes return a [`FileError`], while
    /// [`MasterApplication::on_task_success`] may still report the
    /// [`TaskType::FileRead`](crate::master::TaskType::FileRead) task.
    ///
    /// It needs no [`FileReader`](crate::master::FileReader), so it works with
    /// [`NoReader`](crate::master::NoReader).
    pub async fn read_directory<T: ToString>(
        &self,
        dir_path: T,
        config: FileReadConfig,
        credentials: Option<FileCredentials>,
    ) -> Result<Vec<FileInfo>, FileError> {
        let (promise, rx) = Promise::one_shot();
        let path = dir_path.to_string();
        let request = RequestMsg::ReadDirectory(path, config, credentials, promise);
        self.send_request(request).await?;
        self.channel.sender.reply(rx).await
    }

    /// Get information about a file
    pub async fn get_file_info<T: ToString>(&self, file_path: T) -> Result<FileInfo, FileError> {
        let (promise, rx) = Promise::one_shot();
        self.send_request(RequestMsg::GetFileInfo(file_path.to_string(), promise))
            .await?;
        self.channel.sender.reply(rx).await
    }

    /// Send a request for this association to the master. Tests also call it, to keep the
    /// request's promise
    pub(crate) async fn send_request(&self, request: RequestMsg<A>) -> Result<(), Shutdown> {
        self.channel
            .sender
            .send(Message::Request(self.address, request))
            .await
    }
}
