// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::ffi::{CStr, CString};
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::ptr::{null, null_mut};
use std::str::Utf8Error;
use std::time::Duration;

use dnp3::app::{
    BufferSize, ConnectStrategy, Listener, MaybeAsync, PermissionSet, Permissions, RetryStrategy,
    Timeout, TimeoutRangeError, Timestamp,
};
use dnp3::ffi::requests;
use dnp3::ffi::{
    AssociationErrorClass, CommandErrorClass, PollErrorClass, TaskErrorClass, TimeSyncErrorClass,
};
use dnp3::link::{EndpointAddress, SpecialAddressError};
use dnp3::master::*;
use dnp3::tcp::ClientState;

#[cfg(feature = "serial")]
use dnp3::serial::*;
#[cfg(feature = "enable-tls")]
use dnp3::tcp::tls::*;
use dnp3::udp::UdpEndpoint;

use crate::ffi::ParamError;
use crate::{ffi, ByteIterator};

pub struct FileInfoIterator {
    inner: std::vec::IntoIter<FileInfo>,
    current_name: CString,
    current_info: Option<ffi::FileInfo>,
}

impl FileInfoIterator {
    /// Returns `None` if any name contains a NUL, which a C string can't hold
    pub(crate) fn new(items: Vec<FileInfo>) -> Option<Self> {
        if items.iter().any(|x| x.name.contains('\0')) {
            return None;
        }
        Some(Self {
            inner: items.into_iter(),
            current_name: Default::default(),
            current_info: None,
        })
    }

    pub(crate) fn next(&mut self) -> Option<&ffi::FileInfo> {
        let next = self.inner.next()?;
        self.current_name = CString::new(next.name).ok()?;
        let file_type: ffi::FileType = next.file_type.into();
        self.current_info = Some(ffi::FileInfo {
            file_name: self.current_name.as_ptr(),
            file_type: file_type.into(),
            size: next.size,
            time_created: next.time_created.raw_value(),
            permissions: next.permissions.into(),
        });
        self.current_info.as_ref()
    }
}

pub(crate) unsafe fn file_info_iterator_next<'a>(
    iter: *mut crate::FileInfoIterator,
) -> Option<&'a ffi::FileInfo> {
    iter.as_mut()?.next()
}

pub struct MasterChannel {
    pub(crate) runtime: crate::runtime::RuntimeHandle,
    /// Queues requests on the master, whichever kind of channel it is
    pub(crate) handle: dnp3::ffi::Requests,
    channel: Channel,
}

/// The master's own channel, whose type decides which kind of association it can add
enum Channel {
    Stream(dnp3::master::MasterChannel),
    Udp(dnp3::master::UdpMasterChannel),
}

impl MasterChannel {
    /// The channel of a master session that a master server accepted
    pub(crate) fn accepted(
        runtime: crate::runtime::RuntimeHandle,
        channel: dnp3::master::MasterChannel,
    ) -> *mut Self {
        Self::create(runtime, Channel::Stream(channel))
    }

    fn create(runtime: crate::runtime::RuntimeHandle, channel: Channel) -> *mut Self {
        let handle = match &channel {
            Channel::Stream(x) => x.into(),
            Channel::Udp(x) => x.into(),
        };
        Box::into_raw(Box::new(Self {
            runtime,
            handle,
            channel,
        }))
    }

    fn shutdown(&self) {
        match &self.channel {
            Channel::Stream(x) => x.shutdown(),
            Channel::Udp(x) => x.shutdown(),
        }
    }

    async fn enable(&self) -> Result<(), dnp3::app::Shutdown> {
        match &self.channel {
            Channel::Stream(x) => x.enable().await,
            Channel::Udp(x) => x.enable().await,
        }
    }

    async fn disable(&self) -> Result<(), dnp3::app::Shutdown> {
        match &self.channel {
            Channel::Stream(x) => x.disable().await,
            Channel::Udp(x) => x.disable().await,
        }
    }

    async fn get_decode_level(&self) -> Result<dnp3::decode::DecodeLevel, dnp3::app::Shutdown> {
        match &self.channel {
            Channel::Stream(x) => x.get_decode_level().await,
            Channel::Udp(x) => x.get_decode_level().await,
        }
    }

    async fn remove_association(
        &self,
        address: EndpointAddress,
    ) -> Result<(), dnp3::app::Shutdown> {
        match &self.channel {
            Channel::Stream(x) => x.remove_association(address).await,
            Channel::Udp(x) => x.remove_association(address).await,
        }
    }
}

/// Builds the channel's master and spawns it with no associations, which the bindings add later
fn spawn_stream_master(
    runtime: &crate::runtime::RuntimeHandle,
    config: MasterChannelConfig,
    terminal: impl FnOnce(MasterBuilder) -> MasterTask,
) -> Result<*mut MasterChannel, ffi::ParamError> {
    let (builder, channel) = MasterBuilder::new(config);
    runtime.spawn(terminal(builder).run(no_associations))?;
    Ok(MasterChannel::create(
        runtime.clone(),
        Channel::Stream(channel),
    ))
}

/// The `run` factory of a master with no associations, which is never called
fn no_associations(
    _: EndpointAddress,
) -> (
    Box<dyn ReadHandler>,
    Box<dyn AssociationHandler>,
    Box<dyn AssociationInformation>,
) {
    (
        Box::new(NullReadHandler),
        Box::new(NullAssociationHandler),
        Box::new(NullAssociationInformation),
    )
}

struct NullReadHandler;
impl ReadHandler for NullReadHandler {}
struct NullAssociationHandler;
impl AssociationHandler for NullAssociationHandler {}
struct NullAssociationInformation;
impl AssociationInformation for NullAssociationInformation {}

/// The TCP client for `endpoints`, with the options and globals the bindings set
pub(crate) unsafe fn tcp_client(
    link_error_mode: ffi::LinkErrorMode,
    endpoints: *const crate::EndpointList,
    connect_strategy: ffi::ConnectStrategy,
    options: *const crate::ConnectOptions,
    listener: ffi::ClientStateListener,
) -> Result<dnp3::tcp::TcpClient, ffi::ParamError> {
    let endpoints = endpoints.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    let mut list = endpoints
        .to_list()
        .connect_strategy(connect_strategy.into());
    if let Some(options) = options.as_ref() {
        list = options.apply(list);
    }
    let handler = list.into_handler();
    Ok(tcp_client_with_handler(link_error_mode, handler, listener))
}

/// The TCP client whose connections `handler` decides, with the globals the bindings set
pub(crate) fn tcp_client_with_handler(
    link_error_mode: ffi::LinkErrorMode,
    handler: Box<dyn dnp3::tcp::ClientConnectionHandler>,
    listener: ffi::ClientStateListener,
) -> dnp3::tcp::TcpClient {
    dnp3::tcp::TcpClient::with_handler(handler)
        .link_error_mode(link_error_mode.into())
        .no_delay(crate::tcp::client_no_delay())
        .listener(Box::new(listener))
}

pub(crate) unsafe fn master_channel_create_tcp(
    runtime: *mut crate::runtime::Runtime,
    link_error_mode: ffi::LinkErrorMode,
    config: ffi::MasterChannelConfig,
    endpoints: *const crate::EndpointList,
    connect_strategy: ffi::ConnectStrategy,
    listener: ffi::ClientStateListener,
) -> Result<*mut MasterChannel, ffi::ParamError> {
    master_channel_create_tcp_2(
        runtime,
        link_error_mode,
        config,
        endpoints,
        connect_strategy,
        null_mut(),
        listener,
    )
}

pub(crate) unsafe fn master_channel_create_tcp_2(
    runtime: *mut crate::runtime::Runtime,
    link_error_mode: ffi::LinkErrorMode,
    config: ffi::MasterChannelConfig,
    endpoints: *const crate::EndpointList,
    connect_strategy: ffi::ConnectStrategy,
    options: *mut crate::ConnectOptions,
    listener: ffi::ClientStateListener,
) -> Result<*mut MasterChannel, ffi::ParamError> {
    let runtime = runtime
        .as_ref()
        .ok_or(ffi::ParamError::NullParameter)?
        .handle()?;
    let config: MasterChannelConfig = config.try_into()?;
    let client = tcp_client(
        link_error_mode,
        endpoints,
        connect_strategy,
        options,
        listener,
    )?;
    spawn_stream_master(&runtime, config, |builder| builder.tcp_client(client))
}

pub(crate) unsafe fn master_channel_create_tls(
    runtime: *mut crate::runtime::Runtime,
    link_error_mode: ffi::LinkErrorMode,
    config: ffi::MasterChannelConfig,
    endpoints: *const crate::EndpointList,
    connect_strategy: ffi::ConnectStrategy,
    listener: ffi::ClientStateListener,
    tls_config: ffi::TlsClientConfig,
) -> Result<*mut MasterChannel, ffi::ParamError> {
    master_channel_create_tls_2(
        runtime,
        link_error_mode,
        config,
        endpoints,
        connect_strategy,
        null(),
        listener,
        tls_config,
    )
}

#[cfg(not(feature = "enable-tls"))]
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn master_channel_create_tls_2(
    _runtime: *mut crate::runtime::Runtime,
    _link_error_mode: ffi::LinkErrorMode,
    _config: ffi::MasterChannelConfig,
    _endpoints: *const crate::EndpointList,
    _connect_strategy: ffi::ConnectStrategy,
    _connect_options: *const crate::ConnectOptions,
    _listener: ffi::ClientStateListener,
    _tls_config: ffi::TlsClientConfig,
) -> Result<*mut MasterChannel, ffi::ParamError> {
    Err(ffi::ParamError::NoSupport)
}

#[cfg(feature = "enable-tls")]
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn master_channel_create_tls_2(
    runtime: *mut crate::runtime::Runtime,
    link_error_mode: ffi::LinkErrorMode,
    config: ffi::MasterChannelConfig,
    endpoints: *const crate::EndpointList,
    connect_strategy: ffi::ConnectStrategy,
    connect_options: *const crate::ConnectOptions,
    listener: ffi::ClientStateListener,
    tls_config: ffi::TlsClientConfig,
) -> Result<*mut MasterChannel, ffi::ParamError> {
    let runtime = runtime
        .as_ref()
        .ok_or(ffi::ParamError::NullParameter)?
        .handle()?;
    let config: MasterChannelConfig = config.try_into()?;
    let tls_config: TlsClientConfig = tls_config.try_into()?;
    let client = tcp_client(
        link_error_mode,
        endpoints,
        connect_strategy,
        connect_options,
        listener,
    )?
    .tls(tls_config);
    spawn_stream_master(&runtime, config, |builder| builder.tcp_client(client))
}

#[cfg(feature = "enable-tls")]
impl TryFrom<ffi::TlsClientConfig> for TlsClientConfig {
    type Error = ffi::ParamError;

    fn try_from(value: ffi::TlsClientConfig) -> Result<Self, Self::Error> {
        use std::path::Path;

        let optional_password = match value.password().to_str()? {
            "" => None,
            password => Some(password),
        };

        let peer_cert_path = Path::new(value.peer_cert_path().to_str()?);
        let local_cert_path = Path::new(value.local_cert_path().to_str()?);
        let private_key_path = Path::new(value.private_key_path().to_str()?);

        let config = match value.certificate_mode() {
            ffi::CertificateMode::AuthorityBased => {
                let expected_subject_name = value.dns_name().to_str()?;

                let expected_subject_name =
                    if value.allow_server_name_wildcard && expected_subject_name == "*" {
                        None
                    } else {
                        Some(expected_subject_name.to_string())
                    };

                TlsClientConfig::full_pki(
                    expected_subject_name,
                    peer_cert_path,
                    local_cert_path,
                    private_key_path,
                    optional_password,
                    value.min_tls_version().into(),
                )
            }
            ffi::CertificateMode::SelfSigned => TlsClientConfig::self_signed(
                peer_cert_path,
                local_cert_path,
                private_key_path,
                optional_password,
                value.min_tls_version().into(),
            ),
        }
        .map_err(|err| {
            tracing::error!("TLS error: {}", err);
            err
        })?;

        Ok(config)
    }
}

#[cfg(not(feature = "serial"))]
pub(crate) unsafe fn master_channel_create_serial(
    _runtime: *mut crate::runtime::Runtime,
    _config: ffi::MasterChannelConfig,
    _path: &CStr,
    _serial_params: ffi::SerialSettings,
    _retry_delay: Duration,
    _listener: ffi::PortStateListener,
) -> Result<*mut MasterChannel, ffi::ParamError> {
    Err(ffi::ParamError::NoSupport)
}

#[cfg(feature = "serial")]
pub(crate) unsafe fn master_channel_create_serial(
    runtime: *mut crate::runtime::Runtime,
    config: ffi::MasterChannelConfig,
    path: &CStr,
    serial_params: ffi::SerialSettings,
    retry_delay: Duration,
    listener: ffi::PortStateListener,
) -> Result<*mut MasterChannel, ffi::ParamError> {
    let runtime = runtime
        .as_ref()
        .ok_or(ffi::ParamError::NullParameter)?
        .handle()?;
    let config: MasterChannelConfig = config.try_into()?;
    let port = SerialPort::new(path.to_string_lossy(), serial_params.into())
        .retry(RetryStrategy::new(retry_delay, retry_delay))
        .listener(Box::new(listener));
    spawn_stream_master(&runtime, config, |builder| builder.serial(port))
}

pub(crate) unsafe fn master_channel_create_udp(
    runtime: *mut crate::runtime::Runtime,
    config: ffi::MasterChannelConfig,
    local_endpoint: &CStr,
    link_read_mode: ffi::LinkReadMode,
    retry_delay: Duration,
) -> Result<*mut MasterChannel, ffi::ParamError> {
    let runtime = runtime
        .as_ref()
        .ok_or(ffi::ParamError::NullParameter)?
        .handle()?;
    let config: MasterChannelConfig = config.try_into()?;
    let local_endpoint: SocketAddr = local_endpoint.to_str()?.parse()?;
    let retry_delay = Timeout::from_duration(retry_delay)?.into();
    let endpoint = UdpEndpoint::new(local_endpoint)
        .read_mode(link_read_mode.into())
        .retry(RetryStrategy::new(retry_delay, retry_delay));

    let (builder, channel) = UdpMasterBuilder::new(config);
    runtime.spawn(builder.udp(endpoint).run(no_associations))?;
    Ok(MasterChannel::create(
        runtime.clone(),
        Channel::Udp(channel),
    ))
}

/// The completion of a request: `callback` in a promise that reports a failure if it's dropped
/// uncompleted. Callers build it only once the request is queued, through `|| completion(..)`.
fn completion<T, V>(callback: T) -> impl FnOnce(V) + Send + Sync + 'static
where
    T: sfio_promise::FutureType<V> + Send + Sync + 'static,
    V: Send + Sync + 'static,
{
    let promise = sfio_promise::wrap(callback);
    move |res| promise.complete(res)
}

pub(crate) unsafe fn master_channel_destroy(channel: *mut MasterChannel) {
    if !channel.is_null() {
        let channel = Box::from_raw(channel);
        // stop the master even if something else still holds a handle to it
        channel.shutdown();
    }
}

pub(crate) unsafe fn master_channel_shutdown(channel: *mut MasterChannel) {
    if let Some(channel) = channel.as_ref() {
        channel.shutdown();
    }
}

pub(crate) unsafe fn master_channel_enable(
    channel: *mut crate::MasterChannel,
) -> Result<(), ffi::ParamError> {
    let channel = channel.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    channel.runtime.block_on(channel.enable())??;
    Ok(())
}

pub(crate) unsafe fn master_channel_disable(
    channel: *mut crate::MasterChannel,
) -> Result<(), ffi::ParamError> {
    let channel = channel.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    channel.runtime.block_on(channel.disable())??;
    Ok(())
}

pub(crate) unsafe fn master_channel_add_association(
    channel: *mut MasterChannel,
    address: u16,
    config: ffi::AssociationConfig,
    read_handler: ffi::ReadHandler,
    assoc_handler: ffi::AssociationHandler,
    assoc_info: ffi::AssociationInformation,
) -> Result<ffi::AssociationId, ffi::ParamError> {
    let channel = channel.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(address)?;
    let config: AssociationConfig = config.try_into()?;

    let Channel::Stream(stream) = &channel.channel else {
        return Err(ffi::ParamError::WrongChannelType);
    };
    let future = stream.add_association(
        address,
        config,
        Box::new(read_handler),
        Box::new(assoc_handler),
        Box::new(assoc_info),
    );

    channel.runtime.block_on(future)??;
    Ok(ffi::AssociationId {
        address: address.raw_value(),
    })
}

pub(crate) unsafe fn master_channel_add_udp_association(
    channel: *mut MasterChannel,
    address: u16,
    destination: &CStr,
    config: ffi::AssociationConfig,
    read_handler: ffi::ReadHandler,
    assoc_handler: ffi::AssociationHandler,
    assoc_info: ffi::AssociationInformation,
) -> Result<ffi::AssociationId, ffi::ParamError> {
    let channel = channel.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(address)?;
    let config: AssociationConfig = config.try_into()?;
    let destination: SocketAddr = destination.to_str()?.parse()?;

    let Channel::Udp(udp) = &channel.channel else {
        return Err(ffi::ParamError::WrongChannelType);
    };
    let future = udp.add_association(
        address,
        destination,
        config,
        Box::new(read_handler),
        Box::new(assoc_handler),
        Box::new(assoc_info),
    );

    channel.runtime.block_on(future)??;
    Ok(ffi::AssociationId {
        address: address.raw_value(),
    })
}

impl TryFrom<ffi::AssociationConfig> for AssociationConfig {
    type Error = ffi::ParamError;

    fn try_from(config: ffi::AssociationConfig) -> Result<Self, Self::Error> {
        Ok(AssociationConfig::default()
            .response_timeout(Timeout::from_duration(Duration::from_millis(
                config.response_timeout,
            ))?)
            .disable_unsol_classes(convert_event_classes(config.disable_unsol_classes()))
            .enable_unsol_classes(convert_event_classes(config.enable_unsol_classes()))
            .startup_integrity_classes(convert_classes(config.startup_integrity_classes()))
            .auto_time_sync(convert_auto_time_sync(&config.auto_time_sync()))
            .auto_tasks_retry_strategy(RetryStrategy::new(
                config.auto_tasks_retry_strategy.min_delay(),
                config.auto_tasks_retry_strategy.max_delay(),
            ))
            .keep_alive(crate::keep_alive(config.keep_alive()))
            .auto_integrity_scan_on_buffer_overflow(config.auto_integrity_scan_on_buffer_overflow())
            .event_scan_on_events_available(convert_event_classes(
                config.event_scan_on_events_available(),
            ))
            .max_queued_user_requests(config.max_queued_user_requests as usize))
    }
}

impl From<TimeoutRangeError> for ffi::ParamError {
    fn from(_: TimeoutRangeError) -> Self {
        ffi::ParamError::InvalidTimeout
    }
}

pub(crate) unsafe fn master_channel_remove_association(
    channel: *mut crate::MasterChannel,
    id: ffi::AssociationId,
) -> Result<(), ffi::ParamError> {
    let channel = channel.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    let endpoint = EndpointAddress::try_new(id.address)?;

    channel
        .runtime
        .block_on(channel.remove_association(endpoint))??;

    Ok(())
}

pub(crate) unsafe fn master_channel_add_poll(
    channel: *mut MasterChannel,
    id: ffi::AssociationId,
    request: *mut crate::ReadRequest,
    period: std::time::Duration,
) -> Result<ffi::PollId, ffi::ParamError> {
    let channel = channel.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(id.address)?;
    let request = request.as_ref().ok_or(ffi::ParamError::NullParameter)?;

    let association = dnp3::ffi::association(address, &channel.handle);
    let handle = channel
        .runtime
        .block_on(association.add_poll(request.clone_inner(), period))??;

    Ok(ffi::PollId {
        association_id: id.address,
        id: dnp3::ffi::poll_id(&handle),
    })
}

pub(crate) unsafe fn master_channel_remove_poll(
    channel: *mut crate::MasterChannel,
    poll: ffi::PollId,
) -> Result<(), ffi::ParamError> {
    let channel = channel.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    let endpoint = EndpointAddress::try_new(poll.association_id)?;

    let poll = dnp3::ffi::poll(dnp3::ffi::association(endpoint, &channel.handle), poll.id);

    channel.runtime.block_on(poll.remove())??;

    Ok(())
}

pub(crate) unsafe fn master_channel_demand_poll(
    channel: *mut crate::MasterChannel,
    poll: ffi::PollId,
) -> Result<(), ffi::ParamError> {
    let channel = channel.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    let endpoint = EndpointAddress::try_new(poll.association_id)?;

    let poll = dnp3::ffi::poll(dnp3::ffi::association(endpoint, &channel.handle), poll.id);

    channel.runtime.block_on(poll.demand())??;

    Ok(())
}

pub(crate) unsafe fn master_channel_read(
    channel: *mut crate::MasterChannel,
    association: ffi::AssociationId,
    request: *mut crate::ReadRequest,
    callback: ffi::ReadTaskCallback,
) -> Result<(), ffi::ParamError> {
    let channel = channel.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(association.address)?;
    let request = request
        .as_ref()
        .ok_or(ffi::ParamError::NullParameter)?
        .clone_inner();

    requests::read(&channel.handle, address, request, || completion(callback))?;
    Ok(())
}

pub(crate) unsafe fn master_channel_write_dead_bands(
    channel: *mut crate::MasterChannel,
    association: ffi::AssociationId,
    request: *mut crate::WriteDeadBandRequest,
    callback: ffi::EmptyResponseCallback,
) -> Result<(), ffi::ParamError> {
    let channel = channel.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(association.address)?;
    let request = request.as_mut().ok_or(ffi::ParamError::NullParameter)?;
    requests::write_dead_bands(
        &channel.handle,
        address,
        || request.build(),
        || completion(callback),
    )?;
    Ok(())
}

pub(crate) unsafe fn master_channel_send_and_expect_empty_response(
    channel: *mut crate::MasterChannel,
    association: ffi::AssociationId,
    function: ffi::FunctionCode,
    request: *mut crate::Request,
    callback: ffi::EmptyResponseCallback,
) -> Result<(), ffi::ParamError> {
    let channel = channel.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(association.address)?;
    let function: dnp3::app::FunctionCode = function.into();
    let request = request
        .as_ref()
        .ok_or(ffi::ParamError::NullParameter)?
        .clone_inner();
    requests::send_and_expect_empty_response(&channel.handle, address, function, request, || {
        completion(callback)
    })?;
    Ok(())
}

pub(crate) unsafe fn master_channel_read_with_handler(
    channel: *mut crate::MasterChannel,
    association: ffi::AssociationId,
    request: *mut crate::ReadRequest,
    handler: ffi::ReadHandler,
    callback: ffi::ReadTaskCallback,
) -> Result<(), ffi::ParamError> {
    let channel = channel.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(association.address)?;
    let request = request
        .as_ref()
        .ok_or(ffi::ParamError::NullParameter)?
        .clone_inner();

    requests::read_with_handler(&channel.handle, address, request, handler, || {
        completion(callback)
    })?;
    Ok(())
}

pub(crate) unsafe fn master_channel_operate(
    channel: *mut crate::MasterChannel,
    association: ffi::AssociationId,
    mode: ffi::CommandMode,
    commands: *mut crate::CommandSet,
    callback: ffi::CommandTaskCallback,
) -> Result<(), ffi::ParamError> {
    let channel = channel.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(association.address)?;
    let headers = commands
        .as_ref()
        .ok_or(ffi::ParamError::NullParameter)?
        .clone()
        .build();

    requests::operate(&channel.handle, address, mode.into(), headers, || {
        completion(callback)
    })?;
    Ok(())
}

pub(crate) unsafe fn master_channel_operate_no_ack(
    channel: *mut crate::MasterChannel,
    association: ffi::AssociationId,
    commands: *mut crate::CommandSet,
    callback: ffi::CommandTaskCallback,
) -> Result<(), ffi::ParamError> {
    let channel = channel.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(association.address)?;
    let headers = commands
        .as_ref()
        .ok_or(ffi::ParamError::NullParameter)?
        .clone()
        .build();

    requests::operate_no_ack(&channel.handle, address, headers, || {
        let promise = sfio_promise::wrap(callback);
        move |res: Result<(), TaskError>| promise.complete(res.map_err(CommandError::from))
    })?;
    Ok(())
}

impl From<CommandError> for ffi::CommandError {
    fn from(value: CommandError) -> Self {
        match CommandErrorClass::from(value) {
            CommandErrorClass::Task(err) => err.into(),
            CommandErrorClass::BadStatus => Self::BadStatus,
            CommandErrorClass::HeaderMismatch => Self::HeaderMismatch,
        }
    }
}

impl From<TimeSyncError> for ffi::TimeSyncError {
    fn from(err: TimeSyncError) -> Self {
        match TimeSyncErrorClass::from(err) {
            TimeSyncErrorClass::Task(err) => err.into(),
            TimeSyncErrorClass::ClockRollback => Self::ClockRollback,
            TimeSyncErrorClass::BadOutstationTimeDelay => Self::BadOutstationTimeDelay,
            TimeSyncErrorClass::Overflow => Self::Overflow,
            TimeSyncErrorClass::StillNeedsTime => Self::StillNeedsTime,
        }
    }
}

pub(crate) unsafe fn master_channel_synchronize_time(
    channel: *mut crate::MasterChannel,
    association: ffi::AssociationId,
    mode: ffi::TimeSyncMode,
    callback: ffi::TimeSyncTaskCallback,
) -> Result<(), ffi::ParamError> {
    let channel = channel.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(association.address)?;

    requests::synchronize_time(&channel.handle, address, mode.into(), || {
        completion(callback)
    })?;
    Ok(())
}

pub(crate) unsafe fn master_channel_cold_restart(
    channel: *mut crate::MasterChannel,
    association: ffi::AssociationId,
    callback: ffi::RestartTaskCallback,
) -> Result<(), ffi::ParamError> {
    let channel = channel.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(association.address)?;

    requests::cold_restart(&channel.handle, address, || completion(callback))?;
    Ok(())
}

pub(crate) unsafe fn master_channel_warm_restart(
    channel: *mut crate::MasterChannel,
    association: ffi::AssociationId,
    callback: ffi::RestartTaskCallback,
) -> Result<(), ffi::ParamError> {
    let channel = channel.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(association.address)?;

    requests::warm_restart(&channel.handle, address, || completion(callback))?;
    Ok(())
}

fn credentials(user_name: &CStr, password: &CStr) -> Result<FileCredentials, ffi::ParamError> {
    Ok(FileCredentials::new(
        user_name.to_str()?,
        password.to_str()?,
    ))
}

pub(crate) unsafe fn master_channel_read_file(
    channel: *mut crate::MasterChannel,
    association: ffi::AssociationId,
    remote_file_path: &CStr,
    config: ffi::FileReadConfig,
    reader: ffi::FileReader,
) -> Result<(), ffi::ParamError> {
    master_channel_read_file_internal(channel, association, remote_file_path, config, reader, None)
}

pub(crate) unsafe fn master_channel_read_file_with_auth(
    channel: *mut crate::MasterChannel,
    association: ffi::AssociationId,
    remote_file_path: &CStr,
    config: ffi::FileReadConfig,
    reader: ffi::FileReader,
    user_name: &CStr,
    password: &CStr,
) -> Result<(), ffi::ParamError> {
    let credentials = credentials(user_name, password)?;

    master_channel_read_file_internal(
        channel,
        association,
        remote_file_path,
        config,
        reader,
        Some(credentials),
    )
}

unsafe fn master_channel_read_file_internal(
    channel: *mut crate::MasterChannel,
    association: ffi::AssociationId,
    remote_file_path: &CStr,
    config: ffi::FileReadConfig,
    reader: ffi::FileReader,
    credentials: Option<dnp3::master::FileCredentials>,
) -> Result<(), ffi::ParamError> {
    let channel = channel.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(association.address)?;
    let remote_file_path = remote_file_path.to_str()?.to_string();
    let config: FileReadConfig = config.into();
    requests::read_file(
        &channel.handle,
        address,
        remote_file_path,
        config,
        reader,
        credentials,
    )?;
    Ok(())
}

pub(crate) unsafe fn master_channel_read_directory(
    channel: *mut crate::MasterChannel,
    association: ffi::AssociationId,
    dir_path: &CStr,
    config: ffi::DirReadConfig,
    callback: ffi::ReadDirectoryCallback,
) -> Result<(), ffi::ParamError> {
    master_channel_read_directory_generic(channel, association, dir_path, config, callback, None)
}

pub(crate) unsafe fn master_channel_read_directory_with_auth(
    channel: *mut crate::MasterChannel,
    association: ffi::AssociationId,
    dir_path: &CStr,
    config: ffi::DirReadConfig,
    user_name: &CStr,
    password: &CStr,
    callback: ffi::ReadDirectoryCallback,
) -> Result<(), ffi::ParamError> {
    let credentials = credentials(user_name, password)?;

    master_channel_read_directory_generic(
        channel,
        association,
        dir_path,
        config,
        callback,
        Some(credentials),
    )
}

unsafe fn master_channel_read_directory_generic(
    channel: *mut crate::MasterChannel,
    association: ffi::AssociationId,
    dir_path: &CStr,
    config: ffi::DirReadConfig,
    callback: ffi::ReadDirectoryCallback,
    credentials: Option<FileCredentials>,
) -> Result<(), ffi::ParamError> {
    let channel = channel.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(association.address)?;
    let dir_path = dir_path.to_str()?.to_string();

    let config = config.into();
    requests::read_directory(
        &channel.handle,
        address,
        dir_path,
        config,
        credentials,
        || completion(callback),
    )?;
    Ok(())
}

pub(crate) unsafe fn master_channel_get_file_info(
    channel: *mut crate::MasterChannel,
    association: ffi::AssociationId,
    file_name: &CStr,
    callback: ffi::FileInfoCallback,
) -> Result<(), ffi::ParamError> {
    let channel = channel.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(association.address)?;
    let file_name = file_name.to_str()?.to_string();

    requests::get_file_info(&channel.handle, address, file_name, || completion(callback))?;
    Ok(())
}

pub(crate) unsafe fn master_channel_get_file_auth_key(
    channel: *mut crate::MasterChannel,
    association: ffi::AssociationId,
    user_name: &CStr,
    password: &CStr,
    callback: ffi::FileAuthCallback,
) -> Result<(), ffi::ParamError> {
    let channel = channel.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(association.address)?;

    let credentials = FileCredentials::new(user_name.to_str()?, password.to_str()?);

    requests::get_file_auth_key(&channel.handle, address, credentials, || {
        completion(callback)
    })?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn master_channel_open_file(
    channel: *mut crate::MasterChannel,
    association: ffi::AssociationId,
    file_name: &CStr,
    auth_key: u32,
    permissions: ffi::Permissions,
    file_size: u32,
    file_mode: ffi::FileMode,
    max_block_size: u16,
    callback: ffi::FileOpenCallback,
) -> Result<(), ffi::ParamError> {
    let channel = channel.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(association.address)?;
    let file_name = file_name.to_str()?.to_string();
    let request = requests::OpenFileRequest {
        file_name,
        auth_key: AuthKey::new(auth_key),
        permissions: permissions.into(),
        file_size,
        file_mode: file_mode.into(),
        max_block_size,
    };
    requests::open_file(&channel.handle, address, request, || completion(callback))?;
    Ok(())
}

pub(crate) unsafe fn master_channel_write_file_block(
    channel: *mut MasterChannel,
    association: ffi::AssociationId,
    file_handle: u32,
    block_number: u32,
    last_block: bool,
    block_data: *const crate::ByteCollection,
    callback: ffi::FileOperationCallback,
) -> Result<(), ffi::ParamError> {
    let channel = channel.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(association.address)?;
    let block_data = &block_data
        .as_ref()
        .ok_or(ffi::ParamError::NullParameter)?
        .inner;
    let mut block_num = dnp3::ffi::block_number(block_number);
    if last_block {
        block_num.set_last();
    }
    let handle = FileHandle::new(file_handle);
    requests::write_file_block(
        &channel.handle,
        address,
        handle,
        block_num,
        || block_data.clone(),
        || completion(callback),
    )?;
    Ok(())
}

pub(crate) unsafe fn master_channel_close_file(
    channel: *mut MasterChannel,
    association: ffi::AssociationId,
    file_handle: u32,
    callback: ffi::FileOperationCallback,
) -> Result<(), ffi::ParamError> {
    let channel = channel.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(association.address)?;
    let handle = FileHandle::new(file_handle);
    requests::close_file(&channel.handle, address, handle, || completion(callback))?;
    Ok(())
}

pub(crate) unsafe fn master_channel_check_link_status(
    channel: *mut MasterChannel,
    association: ffi::AssociationId,
    callback: ffi::LinkStatusCallback,
) -> Result<(), ffi::ParamError> {
    let channel = channel.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(association.address)?;

    requests::check_link_status(&channel.handle, address, || completion(callback))?;
    Ok(())
}

pub(crate) unsafe fn master_channel_set_decode_level(
    channel: *mut MasterChannel,
    level: ffi::DecodeLevel,
) -> Result<(), ffi::ParamError> {
    let channel = channel.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    requests::set_decode_level(&channel.handle, level.into())?;
    Ok(())
}

pub(crate) unsafe fn master_channel_get_decode_level(
    channel: *mut MasterChannel,
) -> Result<ffi::DecodeLevel, ffi::ParamError> {
    let channel = channel.as_ref().ok_or(ffi::ParamError::NullParameter)?;

    let result = channel.runtime.block_on(channel.get_decode_level())??;

    Ok(result.into())
}

fn convert_event_classes(config: &ffi::EventClasses) -> EventClasses {
    EventClasses::new(config.class1, config.class2, config.class3)
}

fn convert_classes(config: &ffi::Classes) -> Classes {
    Classes::new(
        config.class0,
        EventClasses::new(config.class1, config.class2, config.class3),
    )
}

fn convert_auto_time_sync(config: &ffi::AutoTimeSync) -> Option<TimeSyncProcedure> {
    match config {
        ffi::AutoTimeSync::None => None,
        ffi::AutoTimeSync::Lan => Some(TimeSyncProcedure::Lan),
        ffi::AutoTimeSync::NonLan => Some(TimeSyncProcedure::NonLan),
        ffi::AutoTimeSync::DirectWriteAbsTime => Some(TimeSyncProcedure::DirectWriteAbsTime),
    }
}

impl From<ffi::UtcTimestamp> for Option<Timestamp> {
    fn from(from: ffi::UtcTimestamp) -> Self {
        if from.is_valid {
            Some(Timestamp::new(from.value))
        } else {
            None
        }
    }
}

impl Listener<ClientState> for ffi::ClientStateListener {
    fn update(&mut self, value: ClientState) -> MaybeAsync<()> {
        self.on_change(value.into());
        MaybeAsync::ready(())
    }
}

impl From<ClientState> for ffi::ClientState {
    fn from(value: ClientState) -> Self {
        match value {
            ClientState::Disabled => Self::Disabled,
            ClientState::Connecting => Self::Connecting,
            ClientState::Connected => Self::Connected,
            ClientState::WaitAfterFailedConnect(_) => Self::WaitAfterFailedConnect,
            ClientState::WaitAfterDisconnect(_) => Self::WaitAfterDisconnect,
            ClientState::Shutdown => Self::Shutdown,
        }
    }
}

impl From<ffi::Permissions> for Permissions {
    fn from(value: ffi::Permissions) -> Self {
        Self {
            world: value.world.into(),
            group: value.group.into(),
            owner: value.owner.into(),
        }
    }
}

impl From<ffi::PermissionSet> for PermissionSet {
    fn from(value: ffi::PermissionSet) -> Self {
        Self {
            execute: value.execute,
            write: value.write,
            read: value.read,
        }
    }
}

#[cfg(feature = "serial")]
impl Listener<PortState> for ffi::PortStateListener {
    fn update(&mut self, value: PortState) -> MaybeAsync<()> {
        self.on_change(value.into());
        MaybeAsync::ready(())
    }
}

#[cfg(feature = "serial")]
impl From<PortState> for ffi::PortState {
    fn from(value: PortState) -> Self {
        match value {
            PortState::Disabled => Self::Disabled,
            PortState::Wait(_) => Self::Wait,
            PortState::Open => Self::Open,
            PortState::Shutdown => Self::Shutdown,
        }
    }
}

pub struct EndpointList {
    main: String,
    others: Vec<String>,
}

impl EndpointList {
    pub(crate) fn to_list(&self) -> dnp3::tcp::EndpointList {
        self.others.iter().fold(
            dnp3::tcp::EndpointList::new(self.main.clone()),
            |list, x| list.add_endpoint(x.clone()),
        )
    }
}

pub(crate) unsafe fn endpoint_list_create(main_endpoint: &CStr) -> *mut EndpointList {
    Box::into_raw(Box::new(EndpointList {
        main: main_endpoint.to_string_lossy().to_string(),
        others: Vec::new(),
    }))
}

pub(crate) unsafe fn endpoint_list_destroy(list: *mut EndpointList) {
    drop(Box::from_raw(list));
}

pub(crate) unsafe fn endpoint_list_add(list: *mut EndpointList, endpoint: &CStr) {
    if let Some(list) = list.as_mut() {
        list.others.push(endpoint.to_string_lossy().to_string());
    }
}

impl TryFrom<ffi::MasterChannelConfig> for MasterChannelConfig {
    type Error = ParamError;

    fn try_from(config: ffi::MasterChannelConfig) -> Result<Self, Self::Error> {
        let address = EndpointAddress::try_new(config.address())?;

        let master = MasterConfig::new(address)
            .tx_buffer_size(BufferSize::new(config.tx_buffer_size() as usize)?)
            .rx_buffer_size(BufferSize::new(config.rx_buffer_size() as usize)?)
            .parse_zero_length_strings(crate::app_options::zero_length_strings_parsed());
        Ok(MasterChannelConfig::new(master)
            .decode_level(config.decode_level().clone().into())
            .request_queue_size(
                NonZeroUsize::new(config.request_queue_size().into()).unwrap_or(NonZeroUsize::MIN),
            ))
    }
}

impl From<Utf8Error> for ffi::ParamError {
    fn from(_: Utf8Error) -> Self {
        Self::StringNotUtf8
    }
}

impl From<ffi::RetryStrategy> for RetryStrategy {
    fn from(x: ffi::RetryStrategy) -> Self {
        RetryStrategy::new(x.min_delay(), x.max_delay())
    }
}

#[cfg(feature = "serial")]
impl From<ffi::SerialSettings> for SerialSettings {
    fn from(from: ffi::SerialSettings) -> Self {
        Self::default()
            .baud_rate(from.baud_rate())
            .data_bits(match from.data_bits() {
                ffi::DataBits::Five => DataBits::Five,
                ffi::DataBits::Six => DataBits::Six,
                ffi::DataBits::Seven => DataBits::Seven,
                ffi::DataBits::Eight => DataBits::Eight,
            })
            .flow_control(match from.flow_control() {
                ffi::FlowControl::None => FlowControl::None,
                ffi::FlowControl::Software => FlowControl::Software,
                ffi::FlowControl::Hardware => FlowControl::Hardware,
            })
            .parity(match from.parity() {
                ffi::Parity::None => Parity::None,
                ffi::Parity::Odd => Parity::Odd,
                ffi::Parity::Even => Parity::Even,
            })
            .stop_bits(match from.stop_bits() {
                ffi::StopBits::One => StopBits::One,
                ffi::StopBits::Two => StopBits::Two,
            })
    }
}

impl From<ffi::FileMode> for FileMode {
    fn from(value: ffi::FileMode) -> Self {
        match value {
            ffi::FileMode::Read => Self::Read,
            ffi::FileMode::Write => Self::Write,
            ffi::FileMode::Append => Self::Append,
        }
    }
}

impl From<ffi::CommandMode> for CommandMode {
    fn from(x: ffi::CommandMode) -> Self {
        match x {
            ffi::CommandMode::DirectOperate => Self::DirectOperate,
            ffi::CommandMode::SelectBeforeOperate => Self::SelectBeforeOperate,
        }
    }
}

impl From<ffi::TimeSyncMode> for TimeSyncProcedure {
    fn from(x: ffi::TimeSyncMode) -> Self {
        match x {
            ffi::TimeSyncMode::Lan => Self::Lan,
            ffi::TimeSyncMode::NonLan => Self::NonLan,
            ffi::TimeSyncMode::DirectWriteAbsTime => Self::DirectWriteAbsTime,
        }
    }
}

impl From<SpecialAddressError> for ffi::ParamError {
    fn from(_: SpecialAddressError) -> Self {
        Self::InvalidDnp3Address
    }
}

impl From<AssociationError> for ffi::ParamError {
    fn from(error: AssociationError) -> Self {
        match AssociationErrorClass::from(error) {
            AssociationErrorClass::Shutdown => Self::AlreadyShutdown,
            AssociationErrorClass::DuplicateAddress => Self::AssociationDuplicateAddress,
        }
    }
}

impl From<PollError> for ffi::ParamError {
    fn from(error: PollError) -> Self {
        match PollErrorClass::from(error) {
            PollErrorClass::Shutdown => Self::AlreadyShutdown,
            PollErrorClass::NoSuchAssociation => Self::AssociationDoesNotExist,
        }
    }
}

impl FileReader for ffi::FileReader {
    fn opened(&mut self, size: u32) -> FileAction {
        if ffi::FileReader::opened(self, size).unwrap_or(false) {
            FileAction::Continue
        } else {
            FileAction::Abort
        }
    }

    fn block_received(&mut self, block_num: u32, data: &[u8]) -> MaybeAsync<FileAction> {
        let mut iter = ByteIterator::new(data);
        if ffi::FileReader::block_received(self, block_num, &mut iter).unwrap_or(false) {
            MaybeAsync::ready(FileAction::Continue)
        } else {
            MaybeAsync::ready(FileAction::Abort)
        }
    }

    fn aborted(&mut self, err: FileError) {
        ffi::FileReader::aborted(self, err.into());
    }

    fn completed(&mut self) {
        ffi::FileReader::completed(self);
    }
}

#[cfg(feature = "enable-tls")]
impl From<TlsError> for ffi::ParamError {
    fn from(error: TlsError) -> Self {
        match dnp3::ffi::TlsErrorClass::from(error) {
            dnp3::ffi::TlsErrorClass::InvalidDnsName => Self::InvalidDnsName,
            dnp3::ffi::TlsErrorClass::Other => Self::OtherTlsError,
        }
    }
}

#[cfg(feature = "enable-tls")]
impl From<ffi::MinTlsVersion> for MinTlsVersion {
    fn from(from: ffi::MinTlsVersion) -> Self {
        match from {
            ffi::MinTlsVersion::V12 => Self::V12,
            ffi::MinTlsVersion::V13 => Self::V13,
        }
    }
}

impl From<ffi::ConnectStrategy> for ConnectStrategy {
    fn from(value: ffi::ConnectStrategy) -> Self {
        ConnectStrategy::new(
            value.min_connect_delay(),
            value.max_connect_delay(),
            value.reconnect_delay(),
        )
    }
}

macro_rules! define_task_from_impl {
    ($name:ident, $system_time_not_available:ident) => {
        impl From<TaskErrorClass> for ffi::$name {
            fn from(err: TaskErrorClass) -> Self {
                match err {
                    TaskErrorClass::TooManyRequests => Self::TooManyRequests,
                    TaskErrorClass::NoConnection => Self::NoConnection,
                    TaskErrorClass::UnsupportedResponse => Self::UnsupportedResponse,
                    TaskErrorClass::BadResponse => Self::BadResponse,
                    TaskErrorClass::UnsupportedOrBadResponse => Self::UnsupportedOrBadResponse,
                    TaskErrorClass::ResponseTimeout => Self::ResponseTimeout,
                    TaskErrorClass::WriteError => Self::WriteError,
                    TaskErrorClass::AssociationRemoved => Self::AssociationRemoved,
                    TaskErrorClass::Shutdown => Self::Shutdown,
                    TaskErrorClass::BadEncoding => Self::BadEncoding,
                    TaskErrorClass::IinError => Self::IinError,
                    TaskErrorClass::SystemTimeNotAvailable => Self::$system_time_not_available,
                }
            }
        }

        impl From<TaskError> for ffi::$name {
            fn from(err: TaskError) -> Self {
                TaskErrorClass::from(err).into()
            }
        }
    };
}

// only a time sync reports SystemTimeNotAvailable; the other errors keep the mapping it had before it
// was a separate variant
define_task_from_impl!(CommandError, BadResponse);
define_task_from_impl!(TimeSyncError, SystemTimeNotAvailable);
define_task_from_impl!(RestartError, BadResponse);
define_task_from_impl!(ReadError, BadResponse);
define_task_from_impl!(LinkStatusError, BadResponse);
define_task_from_impl!(TaskError, SystemTimeNotAvailable);
define_task_from_impl!(EmptyResponseError, BadResponse);
define_task_from_impl!(FileError, BadResponse);

impl From<ffi::FileReadConfig> for FileReadConfig {
    fn from(value: ffi::FileReadConfig) -> Self {
        Self::new()
            .max_block_size(value.max_block_size)
            .max_file_size(value.max_file_size as usize)
    }
}

impl From<ffi::DirReadConfig> for DirReadConfig {
    fn from(value: ffi::DirReadConfig) -> Self {
        Self::new()
            .max_block_size(value.max_block_size)
            .max_file_size(value.max_file_size as usize)
    }
}

impl From<ffi::FunctionCode> for dnp3::app::FunctionCode {
    fn from(value: ffi::FunctionCode) -> Self {
        match value {
            ffi::FunctionCode::Confirm => Self::Confirm,
            ffi::FunctionCode::Read => Self::Read,
            ffi::FunctionCode::Write => Self::Write,
            ffi::FunctionCode::Select => Self::Select,
            ffi::FunctionCode::Operate => Self::Operate,
            ffi::FunctionCode::DirectOperate => Self::DirectOperate,
            ffi::FunctionCode::DirectOperateNoResponse => Self::DirectOperateNoResponse,
            ffi::FunctionCode::ImmediateFreeze => Self::ImmediateFreeze,
            ffi::FunctionCode::ImmediateFreezeNoResponse => Self::ImmediateFreezeNoResponse,
            ffi::FunctionCode::FreezeClear => Self::FreezeClear,
            ffi::FunctionCode::FreezeClearNoResponse => Self::FreezeClearNoResponse,
            ffi::FunctionCode::FreezeAtTime => Self::FreezeAtTime,
            ffi::FunctionCode::FreezeAtTimeNoResponse => Self::FreezeAtTimeNoResponse,
            ffi::FunctionCode::ColdRestart => Self::ColdRestart,
            ffi::FunctionCode::WarmRestart => Self::WarmRestart,
            ffi::FunctionCode::InitializeData => Self::InitializeData,
            ffi::FunctionCode::InitializeApplication => Self::InitializeApplication,
            ffi::FunctionCode::StartApplication => Self::StartApplication,
            ffi::FunctionCode::StopApplication => Self::StopApplication,
            ffi::FunctionCode::SaveConfiguration => Self::SaveConfiguration,
            ffi::FunctionCode::EnableUnsolicited => Self::EnableUnsolicited,
            ffi::FunctionCode::DisableUnsolicited => Self::DisableUnsolicited,
            ffi::FunctionCode::AssignClass => Self::AssignClass,
            ffi::FunctionCode::DelayMeasure => Self::DelayMeasure,
            ffi::FunctionCode::RecordCurrentTime => Self::RecordCurrentTime,
            ffi::FunctionCode::OpenFile => Self::OpenFile,
            ffi::FunctionCode::CloseFile => Self::CloseFile,
            ffi::FunctionCode::DeleteFile => Self::DeleteFile,
            ffi::FunctionCode::GetFileInfo => Self::GetFileInfo,
            ffi::FunctionCode::AuthenticateFile => Self::AuthenticateFile,
            ffi::FunctionCode::AbortFile => Self::AbortFile,
            ffi::FunctionCode::Response => Self::Response,
            ffi::FunctionCode::UnsolicitedResponse => Self::UnsolicitedResponse,
        }
    }
}
