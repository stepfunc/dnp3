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
use std::future::Future;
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
    FileReadConfig, OpenFile, OpenFileRequest, Request,
};
use crate::phys::DEFAULT_WRITE_TIMEOUT;
use crate::util::channel::{request_queue, RequestReceiver, RequestSender};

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
    /// A request waits for space when the queue is full.
    #[must_use]
    pub fn request_queue_size(self, value: NonZeroUsize) -> Self {
        Self {
            request_queue_size: value,
            ..self
        }
    }

    /// How long the master waits for one write to the channel to complete (default: 30 seconds)
    ///
    /// A write that takes longer fails and ends the session, as any I/O error does.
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
    /// Create a channel and what its task receives from it, with the queue size and the decode
    /// level of `config`
    pub(crate) fn create(config: &MasterChannelConfig) -> (Self, RequestReceiver<Message<A>>) {
        let (sender, receiver) = request_queue(config.request_queue_size, config.decode_level);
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

    pub(crate) fn set_decode_level(&self, decode_level: DecodeLevel) {
        self.sender.set_decode_level(decode_level);
    }

    pub(crate) fn get_decode_level(&self) -> DecodeLevel {
        self.sender.decode_level()
    }

    async fn add_association(
        &self,
        address: EndpointAddress,
        destination: PhysAddr,
        config: AssociationConfig,
        app: A,
    ) -> Result<AssociationHandle<A>, AssociationError> {
        let app = Box::new(app);
        self.request(move |promise| {
            Message::Master(MasterMsg::AddAssociation(
                address,
                destination,
                config,
                app,
                promise,
            ))
        })
        .await
        .map(|()| AssociationHandle::new(address, self.clone()))
    }

    pub(crate) async fn remove_association(
        &self,
        address: EndpointAddress,
    ) -> Result<(), Shutdown> {
        self.send_master_message(MasterMsg::RemoveAssociation(address))
            .await
    }

    /// Send the message that `build` makes from the promise of its reply, and wait for the
    /// reply: the result, or `Shutdown` if the master can't take the message or can't answer
    async fn request<R, E, F>(&self, build: F) -> Result<R, E>
    where
        E: From<Shutdown>,
        F: FnOnce(Promise<Result<R, E>>) -> Message<A>,
    {
        let (promise, rx) = Promise::one_shot();
        self.sender.send(build(promise)).await?;
        self.sender.reply(rx).await
    }

    pub(crate) fn send_poll_message(
        &self,
        msg: PollMsg,
    ) -> impl Future<Output = Result<(), Shutdown>> + '_ {
        self.sender.send(Message::Poll(msg))
    }

    fn send_master_message(
        &self,
        msg: MasterMsg<A>,
    ) -> impl Future<Output = Result<(), Shutdown>> + '_ {
        self.sender.send(Message::Master(msg))
    }
}

impl<A: MasterApplication> MasterChannel<A> {
    /// Create a channel and what its task receives from it, with the queue size and the decode
    /// level of `config`
    pub(crate) fn create(config: &MasterChannelConfig) -> (Self, RequestReceiver<Message<A>>) {
        let (inner, rx) = Channel::create(config);
        (Self { inner }, rx)
    }

    pub(crate) fn inner(&self) -> &Channel<A> {
        &self.inner
    }

    /// Shut down the master task
    ///
    /// Requests still queued, and any made later, fail with [`Shutdown`]. Shutdown is final:
    /// [`Self::enable`] and [`Self::disable`] do nothing afterwards. The call doesn't wait for the
    /// task.
    pub fn shutdown(&self) {
        self.inner.shutdown();
    }

    /// Enable communications
    ///
    /// A master starts disabled. Once enabled, it connects, or opens its serial port, and runs
    /// until it's disabled or shut down. The call doesn't wait for the task.
    ///
    /// A request made right after this call can fail with
    /// [`TaskErrorKind::NoConnection`](crate::master::TaskErrorKind::NoConnection) while a TCP or
    /// TLS client is still connecting: wait for
    /// [`ClientState::Connected`](crate::tcp::ClientState::Connected) first.
    pub fn enable(&self) {
        self.inner.enable();
    }

    /// Disable communications
    ///
    /// The master closes its connection, or stops connecting, fails the requests whose outcome is
    /// still pending, and waits to be enabled again. The call doesn't wait for the task.
    ///
    /// Disabling the channel of a connection that a master server accepted ends it for good: its
    /// later requests fail with [`Shutdown`].
    pub fn disable(&self) {
        self.inner.disable();
    }

    /// Set the decode level of the channel
    ///
    /// It replaces the level the channel was configured with, and takes effect once the channel
    /// finishes what it's doing. The call doesn't wait for that. Once the channel has
    /// stopped, there is nothing more to log.
    pub fn set_decode_level(&self, decode_level: DecodeLevel) {
        self.inner.set_decode_level(decode_level);
    }

    /// The decode level set last, or the one the channel was configured with
    pub fn get_decode_level(&self) -> DecodeLevel {
        self.inner.get_decode_level()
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
    /// Create a channel and what its task receives from it, with the queue size and the decode
    /// level of `config`
    pub(crate) fn create(config: &MasterChannelConfig) -> (Self, RequestReceiver<Message<A>>) {
        let (inner, rx) = Channel::create(config);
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

    /// Set the decode level of the channel
    ///
    /// It replaces the level the channel was configured with, and takes effect once the channel
    /// finishes what it's doing. The call doesn't wait for that. Once the channel has
    /// stopped, there is nothing more to log.
    pub fn set_decode_level(&self, decode_level: DecodeLevel) {
        self.inner.set_decode_level(decode_level);
    }

    /// The decode level set last, or the one the channel was configured with
    pub fn get_decode_level(&self) -> DecodeLevel {
        self.inner.get_decode_level()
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

    /// The outstation address of the association
    pub fn address(&self) -> EndpointAddress {
        self.address
    }

    /// Add a poll that sends `request`, waiting `period` before each run
    ///
    /// A poll whose request doesn't fit in the master's transmit buffer fails the first time it runs
    /// and is never run again.
    pub async fn add_poll(
        &self,
        request: ReadRequest,
        period: Period,
    ) -> Result<PollHandle<A>, PollError> {
        let address = self.address;
        // the message carries no handle: a handle left in a queue the task can't drain would keep
        // the task alive after every other handle is dropped
        let id = self
            .channel
            .request(move |promise| Message::Poll(PollMsg::Add(address, request, period, promise)))
            .await?;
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
        self.request(move |promise| RequestMsg::Read(request, promise))
            .await
    }

    /// Send a request with the function code and object headers given, expecting an empty response
    ///
    /// Use it for WRITE and freeze requests. A function code whose response isn't empty fails
    /// with `TaskErrorKind::BadEncoding` without being sent; reads go through
    /// [`AssociationHandle::read`].
    pub async fn send_and_expect_empty_response(
        &self,
        function: FunctionCode,
        request: Request,
    ) -> Result<(), TaskError> {
        self.request(move |promise| RequestMsg::ExpectEmptyResponse(function, request, promise))
            .await
    }

    /// Perform an asynchronous READ request whose measurements go to `reader` instead of the
    /// association's application, returning the reader when the read succeeds
    ///
    /// If the read fails, the reader is dropped. The application still receives the task's `on_`
    /// notifications.
    ///
    /// The outstation decides how many fragments a response has, so a reader that collects values
    /// needs a limit of its own. When a response goes past it, abort the read from
    /// [`ReadHandler::end_fragment`](crate::master::ReadHandler::end_fragment), which fails it with
    /// [`TaskErrorKind::ReadAborted`]:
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
    /// [`TaskErrorKind::ReadAborted`]: crate::master::TaskErrorKind::ReadAborted
    pub async fn read_with(
        &self,
        request: ReadRequest,
        reader: A::RequestReader,
    ) -> Result<A::RequestReader, TaskError> {
        let reader = Box::new(reader);
        self.request(move |promise| RequestMsg::ReadWith(request, reader, promise))
            .await
            .map(|reader| *reader)
    }

    /// Perform an asynchronous operate request
    ///
    /// The actual function code used depends on the value of the [CommandMode].
    pub async fn operate(
        &self,
        mode: CommandMode,
        headers: CommandHeaders,
    ) -> Result<(), CommandError> {
        self.request(move |promise| RequestMsg::Operate(mode, headers, promise))
            .await
    }

    /// Perform an asynchronous `DIRECT_OPERATE_NO_ACK` (function code 0x06) request
    ///
    /// The outstation never responds to this function code, so success means only that the
    /// request was written, not that the outstation received or executed the command.
    pub async fn operate_no_ack(&self, headers: CommandHeaders) -> Result<(), TaskError> {
        self.request(move |promise| RequestMsg::OperateNoAck(headers, promise))
            .await
    }

    /// Perform a WARM_RESTART operation
    ///
    /// Returns the delay from the outstation's response as a [Duration]
    pub async fn warm_restart(&self) -> Result<Duration, TaskError> {
        self.request(RequestMsg::WarmRestart).await
    }

    /// Perform a COLD_RESTART operation
    ///
    /// Returns the delay from the outstation's response as a [Duration]
    pub async fn cold_restart(&self) -> Result<Duration, TaskError> {
        self.request(RequestMsg::ColdRestart).await
    }

    /// Perform the specified time synchronization operation
    pub async fn synchronize_time(
        &self,
        procedure: TimeSyncProcedure,
    ) -> Result<(), TimeSyncError> {
        self.request(move |promise| RequestMsg::SynchronizeTime(procedure, promise))
            .await
    }

    /// Write one or more headers of analog input dead-bands to the outstation
    pub async fn write_dead_bands(&self, headers: Vec<DeadBandHeader>) -> Result<(), TaskError> {
        self.request(move |promise| RequestMsg::WriteDeadBands(headers, promise))
            .await
    }

    /// Send a `REQUEST_LINK_STATUS` now, without waiting for the keep-alive period
    ///
    /// This is meant for testing. Configure [`AssociationConfig::keep_alive`] to have the master
    /// send these requests on its own.
    pub async fn check_link_status(&self) -> Result<(), TaskError> {
        self.request(RequestMsg::CheckLinkStatus).await
    }

    /// Obtain an [`AuthKey`] from the outstation which may then be used to open the file.
    pub async fn get_file_auth_key(
        &self,
        credentials: FileCredentials,
    ) -> Result<AuthKey, FileError> {
        self.request(move |promise| RequestMsg::GetFileAuthKey(credentials, promise))
            .await
    }

    /// Open a file on the outstation, to write blocks to it with [`Self::write_file_block`]
    ///
    /// To read a file, use [`Self::read_file`], which opens and closes it.
    pub async fn open_file(&self, request: OpenFileRequest) -> Result<OpenFile, FileError> {
        self.request(move |promise| RequestMsg::OpenFile(request, promise))
            .await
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
        self.request(move |promise| {
            RequestMsg::WriteFileBlock(handle, block_number, block_data, promise)
        })
        .await
    }

    /// Close a file on the outstation
    pub async fn close_file(&self, handle: FileHandle) -> Result<(), FileError> {
        self.request(move |promise| RequestMsg::CloseFile(handle, promise))
            .await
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
    /// It needs no [`FileReader`](crate::master::FileReader), so it works with
    /// [`NoReader`](crate::master::NoReader).
    pub async fn read_directory<T: ToString>(
        &self,
        dir_path: T,
        config: FileReadConfig,
        credentials: Option<FileCredentials>,
    ) -> Result<Vec<FileInfo>, FileError> {
        let path = dir_path.to_string();
        self.request(move |promise| RequestMsg::ReadDirectory(path, config, credentials, promise))
            .await
    }

    /// Get information about a file
    pub async fn get_file_info<T: ToString>(&self, file_path: T) -> Result<FileInfo, FileError> {
        let path = file_path.to_string();
        self.request(move |promise| RequestMsg::GetFileInfo(path, promise))
            .await
    }

    /// Send the request that `build` makes from the promise of its reply, and wait for the
    /// reply: the request's result, or `Shutdown` if the master can't take it or can't answer
    // not an `async fn`, which would hold `build` and the channel's future
    fn request<'a, R: 'a, E: From<Shutdown> + 'a, F>(
        &'a self,
        build: F,
    ) -> impl Future<Output = Result<R, E>> + 'a
    where
        F: FnOnce(Promise<Result<R, E>>) -> RequestMsg<A> + 'a,
    {
        let address = self.address;
        self.channel
            .request(move |promise| Message::Request(address, build(promise)))
    }

    /// Send a request for this association to the master. Tests also call it, to keep the
    /// request's promise
    pub(crate) fn send_request(
        &self,
        request: RequestMsg<A>,
    ) -> impl Future<Output = Result<(), Shutdown>> + '_ {
        self.channel
            .sender
            .send(Message::Request(self.address, request))
    }
}
