// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::ffi::{CStr, CString};
use std::future::{ready, Future};
use std::net::SocketAddr;
use std::num::{NonZeroU16, NonZeroUsize};
use std::str::Utf8Error;
use std::time::Duration;

use dnp3::app::{
    BufferSize, ConnectStrategy, Listener, MaybeAsync, Period, PermissionSet, Permissions,
    RetryStrategy, Timestamp,
};
use dnp3::ffi::requests;
use dnp3::link::{EndpointAddress, SpecialAddressError};
use dnp3::master::*;
use dnp3::tcp::ClientState;

#[cfg(feature = "serial")]
use dnp3::serial::*;
#[cfg(feature = "tls")]
use dnp3::tcp::tls::*;

use crate::ffi::ParamError;
use crate::handler::Application;
use crate::slot::{Config, Slot};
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
    pub(crate) handle: dnp3::ffi::Requests<Application>,
    channel: Channel,
}

/// The master's own channel, whose type decides which kind of association it can add
enum Channel {
    Stream(dnp3::master::MasterChannel<Application>),
    Udp(dnp3::master::UdpMasterChannel<Application>),
}

impl MasterChannel {
    /// The channel of a master session that a master server accepted
    pub(crate) fn accepted(
        runtime: crate::runtime::RuntimeHandle,
        channel: dnp3::master::MasterChannel<Application>,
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
}

/// Builds the channel's master and spawns it with no associations, which the bindings add later
fn spawn_stream_master(
    runtime: &crate::runtime::RuntimeHandle,
    config: MasterChannelConfig,
    terminal: impl FnOnce(MasterBuilder<Application>) -> MasterTask<Application>,
) -> Result<*mut MasterChannel, ffi::ParamError> {
    let (builder, channel) = MasterBuilder::new(config);
    runtime.spawn(terminal(builder).run())?;
    Ok(MasterChannel::create(
        runtime.clone(),
        Channel::Stream(channel),
    ))
}

/// The binding's master channel configuration: Rust's channel config and the master config in it.
/// A channel setting left unset keeps Rust's default.
#[derive(Copy, Clone)]
pub struct ChannelSettings {
    master: MasterConfig,
    decode_level: Option<dnp3::decode::DecodeLevel>,
    request_queue_size: Option<NonZeroUsize>,
    write_timeout: Option<Period>,
}

impl ChannelSettings {
    pub(crate) fn to_config(self) -> MasterChannelConfig {
        let config = MasterChannelConfig::new(self.master);
        let config = match self.decode_level {
            Some(x) => config.decode_level(x),
            None => config,
        };
        let config = match self.request_queue_size {
            Some(x) => config.request_queue_size(x),
            None => config,
        };
        match self.write_timeout {
            Some(x) => config.write_timeout(x),
            None => config,
        }
    }
}

pub(crate) unsafe fn master_channel_config_create(
    address: u16,
) -> Result<*mut crate::MasterChannelConfig, ParamError> {
    let address = EndpointAddress::try_new(address)?;
    Ok(Config::create(ChannelSettings {
        master: MasterConfig::new(address),
        decode_level: None,
        request_queue_size: None,
        write_timeout: None,
    }))
}

pub(crate) unsafe fn master_channel_config_destroy(instance: *mut crate::MasterChannelConfig) {
    Config::destroy(instance)
}

pub(crate) unsafe fn master_channel_config_set_decode_level(
    instance: *mut crate::MasterChannelConfig,
    value: ffi::DecodeLevel,
) -> Result<(), ParamError> {
    let value = value.into();
    Config::update(instance, |x| ChannelSettings {
        decode_level: Some(value),
        ..x
    })
}

pub(crate) unsafe fn master_channel_config_set_tx_buffer_size(
    instance: *mut crate::MasterChannelConfig,
    value: u16,
) -> Result<(), ParamError> {
    let size = BufferSize::saturating(value.into());
    Config::update(instance, |x| ChannelSettings {
        master: x.master.tx_buffer_size(size),
        ..x
    })
}

pub(crate) unsafe fn master_channel_config_set_rx_buffer_size(
    instance: *mut crate::MasterChannelConfig,
    value: u16,
) -> Result<(), ParamError> {
    let size = BufferSize::saturating(value.into());
    Config::update(instance, |x| ChannelSettings {
        master: x.master.rx_buffer_size(size),
        ..x
    })
}

pub(crate) unsafe fn master_channel_config_set_request_queue_size(
    instance: *mut crate::MasterChannelConfig,
    value: u16,
) -> Result<(), ParamError> {
    let size = NonZeroUsize::new(value.into()).unwrap_or(NonZeroUsize::MIN);
    Config::update(instance, |x| ChannelSettings {
        request_queue_size: Some(size),
        ..x
    })
}

pub(crate) unsafe fn master_channel_config_set_write_timeout(
    instance: *mut crate::MasterChannelConfig,
    value: Duration,
) -> Result<(), ParamError> {
    let timeout = Period::saturating(value);
    Config::update(instance, |x| ChannelSettings {
        write_timeout: Some(timeout),
        ..x
    })
}

pub(crate) unsafe fn master_channel_config_set_parse_zero_length_strings(
    instance: *mut crate::MasterChannelConfig,
    value: bool,
) -> Result<(), ParamError> {
    Config::update(instance, |x| ChannelSettings {
        master: x.master.parse_zero_length_strings(value),
        ..x
    })
}

pub(crate) unsafe fn master_channel_start_tcp_client(
    runtime: *mut crate::runtime::Runtime,
    config: *mut crate::MasterChannelConfig,
    client: *mut crate::TcpClient,
) -> Result<*mut MasterChannel, ParamError> {
    let runtime = crate::runtime_handle(runtime)?;
    let config = Config::copy(config)?.to_config();
    let client = Slot::take_from(client)?;
    spawn_stream_master(&runtime, config, |builder| builder.tcp_client(client))
}

#[cfg(feature = "serial")]
pub(crate) unsafe fn master_channel_start_serial(
    runtime: *mut crate::runtime::Runtime,
    config: *mut crate::MasterChannelConfig,
    port: *mut crate::SerialPort,
) -> Result<*mut MasterChannel, ParamError> {
    let runtime = crate::runtime_handle(runtime)?;
    let config = Config::copy(config)?.to_config();
    let port = Slot::take_from(port)?;
    spawn_stream_master(&runtime, config, |builder| builder.serial(port))
}

#[cfg(not(feature = "serial"))]
pub(crate) unsafe fn master_channel_start_serial(
    _runtime: *mut crate::runtime::Runtime,
    _config: *mut crate::MasterChannelConfig,
    _port: *mut crate::SerialPort,
) -> Result<*mut MasterChannel, ParamError> {
    Err(ParamError::NoSupport)
}

pub(crate) unsafe fn master_channel_start_udp(
    runtime: *mut crate::runtime::Runtime,
    config: *mut crate::MasterChannelConfig,
    endpoint: *mut crate::UdpEndpoint,
) -> Result<*mut MasterChannel, ParamError> {
    let runtime = crate::runtime_handle(runtime)?;
    let config = Config::copy(config)?.to_config();
    let endpoint = Slot::take_from(endpoint)?;
    let (builder, channel) = UdpMasterBuilder::new(config);
    runtime.spawn(builder.udp(endpoint).run())?;
    Ok(MasterChannel::create(
        runtime.clone(),
        Channel::Udp(channel),
    ))
}

#[cfg(feature = "tls")]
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
        channel.handle.shutdown();
    }
}

pub(crate) unsafe fn master_channel_shutdown(channel: *mut MasterChannel) {
    if let Some(channel) = channel.as_ref() {
        channel.handle.shutdown();
    }
}

pub(crate) unsafe fn master_channel_enable(channel: *mut crate::MasterChannel) {
    if let Some(channel) = channel.as_ref() {
        channel.handle.enable();
    }
}

pub(crate) unsafe fn master_channel_disable(channel: *mut crate::MasterChannel) {
    if let Some(channel) = channel.as_ref() {
        channel.handle.disable();
    }
}

pub(crate) unsafe fn master_channel_add_association(
    channel: *mut MasterChannel,
    address: u16,
    config: *mut crate::AssociationConfig,
    read_handler: ffi::ReadHandler,
    master_application: ffi::MasterApplication,
) -> Result<ffi::AssociationId, ffi::ParamError> {
    let channel = channel.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(address)?;
    let config = Config::copy(config)?;

    let Channel::Stream(stream) = &channel.channel else {
        return Err(ffi::ParamError::WrongChannelType);
    };
    let app = Application::new(read_handler, master_application);
    let future = stream.add_association(address, config, app);

    channel.runtime.block_on(future)??;
    Ok(ffi::AssociationId {
        address: address.raw_value(),
    })
}

pub(crate) unsafe fn master_channel_add_udp_association(
    channel: *mut MasterChannel,
    address: u16,
    destination: &CStr,
    config: *mut crate::AssociationConfig,
    read_handler: ffi::ReadHandler,
    master_application: ffi::MasterApplication,
) -> Result<ffi::AssociationId, ffi::ParamError> {
    let channel = channel.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(address)?;
    let config = Config::copy(config)?;
    let destination: SocketAddr = destination.to_str()?.parse()?;

    let Channel::Udp(udp) = &channel.channel else {
        return Err(ffi::ParamError::WrongChannelType);
    };
    let app = Application::new(read_handler, master_application);
    let future = udp.add_association(address, destination, config, app);

    channel.runtime.block_on(future)??;
    Ok(ffi::AssociationId {
        address: address.raw_value(),
    })
}

pub(crate) fn association_config_create() -> *mut crate::AssociationConfig {
    Config::create(AssociationConfig::default())
}

pub(crate) unsafe fn association_config_destroy(instance: *mut crate::AssociationConfig) {
    Config::destroy(instance)
}

pub(crate) unsafe fn association_config_set_response_timeout(
    instance: *mut crate::AssociationConfig,
    value: Duration,
) -> Result<(), ParamError> {
    let timeout = Period::saturating(value);
    Config::update(instance, |x| x.response_timeout(timeout))
}

pub(crate) unsafe fn association_config_set_disable_unsol_classes(
    instance: *mut crate::AssociationConfig,
    value: ffi::EventClasses,
) -> Result<(), ParamError> {
    Config::update(instance, |x| {
        x.disable_unsol_classes(convert_event_classes(&value))
    })
}

pub(crate) unsafe fn association_config_set_enable_unsol_classes(
    instance: *mut crate::AssociationConfig,
    value: ffi::EventClasses,
) -> Result<(), ParamError> {
    Config::update(instance, |x| {
        x.enable_unsol_classes(convert_event_classes(&value))
    })
}

pub(crate) unsafe fn association_config_set_startup_integrity_classes(
    instance: *mut crate::AssociationConfig,
    value: ffi::Classes,
) -> Result<(), ParamError> {
    Config::update(instance, |x| {
        x.startup_integrity_classes(convert_classes(&value))
    })
}

pub(crate) unsafe fn association_config_set_auto_time_sync(
    instance: *mut crate::AssociationConfig,
    value: ffi::AutoTimeSync,
) -> Result<(), ParamError> {
    Config::update(instance, |x| {
        x.auto_time_sync(convert_auto_time_sync(&value))
    })
}

pub(crate) unsafe fn association_config_set_auto_tasks_retry_strategy(
    instance: *mut crate::AssociationConfig,
    value: ffi::RetryStrategy,
) -> Result<(), ParamError> {
    Config::update(instance, |x| x.auto_tasks_retry_strategy(value.into()))
}

pub(crate) unsafe fn association_config_set_keep_alive(
    instance: *mut crate::AssociationConfig,
    value: Duration,
) -> Result<(), ParamError> {
    Config::update(instance, |x| x.keep_alive(crate::keep_alive(value)))
}

pub(crate) unsafe fn association_config_set_auto_integrity_scan_on_buffer_overflow(
    instance: *mut crate::AssociationConfig,
    value: bool,
) -> Result<(), ParamError> {
    Config::update(instance, |x| {
        x.auto_integrity_scan_on_buffer_overflow(value)
    })
}

pub(crate) unsafe fn association_config_set_event_scan_on_events_available(
    instance: *mut crate::AssociationConfig,
    value: ffi::EventClasses,
) -> Result<(), ParamError> {
    Config::update(instance, |x| {
        x.event_scan_on_events_available(convert_event_classes(&value))
    })
}

pub(crate) unsafe fn association_config_set_max_queued_user_requests(
    instance: *mut crate::AssociationConfig,
    value: u16,
) -> Result<(), ParamError> {
    // a limit of 0 can't be represented, so it's clamped to 1, as the channel's request queue
    // size is
    let value = NonZeroU16::new(value).unwrap_or(NonZeroU16::MIN);
    Config::update(instance, |x| x.max_queued_user_requests(value))
}

pub(crate) unsafe fn master_channel_remove_association(
    channel: *mut crate::MasterChannel,
    id: ffi::AssociationId,
) -> Result<(), ffi::ParamError> {
    let channel = channel.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    let endpoint = EndpointAddress::try_new(id.address)?;

    channel
        .runtime
        .block_on(channel.handle.remove_association(endpoint))??;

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
        .block_on(association.add_poll(request.clone_inner(), Period::saturating(period)))??;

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

    let poll = dnp3::ffi::poll(endpoint, poll.id, &channel.handle);

    channel.runtime.block_on(poll.remove())??;

    Ok(())
}

pub(crate) unsafe fn master_channel_demand_poll(
    channel: *mut crate::MasterChannel,
    poll: ffi::PollId,
) -> Result<(), ffi::ParamError> {
    let channel = channel.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    let endpoint = EndpointAddress::try_new(poll.association_id)?;

    let poll = dnp3::ffi::poll(endpoint, poll.id, &channel.handle);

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
        match value.kind() {
            CommandErrorKind::Task(err) => err.into(),
            CommandErrorKind::BadStatus(_) => Self::BadStatus,
            CommandErrorKind::HeaderMismatch => Self::HeaderMismatch,
            // a kind added before the bindings have a value for it
            _ => Self::NoConnection,
        }
    }
}

impl From<TimeSyncError> for ffi::TimeSyncError {
    fn from(err: TimeSyncError) -> Self {
        match err.kind() {
            TimeSyncErrorKind::Task(err) => err.into(),
            TimeSyncErrorKind::ClockRollback => Self::ClockRollback,
            TimeSyncErrorKind::BadOutstationTimeDelay => Self::BadOutstationTimeDelay,
            TimeSyncErrorKind::Overflow => Self::Overflow,
            TimeSyncErrorKind::StillNeedsTime => Self::StillNeedsTime,
            // a kind added before the bindings have a value for it
            _ => Self::NoConnection,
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
    let request = requests::OpenFileRequest::new(file_name, open_mode(file_mode))
        .auth_key(AuthKey::new(auth_key))
        .permissions(permissions.into())
        .file_size(file_size)
        .max_block_size(max_block_size);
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
    let mut block_num = BlockNumber::from_raw(block_number);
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

    let result = channel
        .runtime
        .block_on(channel.handle.get_decode_level())??;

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

impl From<Utf8Error> for ffi::ParamError {
    fn from(_: Utf8Error) -> Self {
        Self::StringNotUtf8
    }
}

impl From<ffi::RetryStrategy> for RetryStrategy {
    fn from(x: ffi::RetryStrategy) -> Self {
        RetryStrategy::new(
            Period::saturating(x.min_delay()),
            Period::saturating(x.max_delay()),
        )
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

fn open_mode(value: ffi::FileMode) -> requests::OpenMode {
    match value {
        ffi::FileMode::Read => requests::OpenMode::Read,
        ffi::FileMode::Write => requests::OpenMode::Write,
        ffi::FileMode::Append => requests::OpenMode::Append,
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
        match error.kind() {
            AssociationErrorKind::Shutdown => Self::AlreadyShutdown,
            AssociationErrorKind::DuplicateAddress => Self::AssociationDuplicateAddress,
            // a kind added before the bindings have a value for it
            _ => Self::NoSupport,
        }
    }
}

impl From<PollError> for ffi::ParamError {
    fn from(error: PollError) -> Self {
        match error.kind() {
            PollErrorKind::Shutdown => Self::AlreadyShutdown,
            PollErrorKind::NoSuchAssociation => Self::AssociationDoesNotExist,
            // demanding or removing a poll reports only that the request was queued
            PollErrorKind::NoSuchPoll => Self::AssociationDoesNotExist,
            // a kind added before the bindings have a value for it
            _ => Self::NoSupport,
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

    fn block_received(&mut self, block_num: u32, data: &[u8]) -> impl Future<Output = FileAction> {
        let mut iter = ByteIterator::new(data);
        if ffi::FileReader::block_received(self, block_num, &mut iter).unwrap_or(false) {
            ready(FileAction::Continue)
        } else {
            ready(FileAction::Abort)
        }
    }

    fn aborted(&mut self, err: FileError) {
        ffi::FileReader::aborted(self, err.into());
    }

    fn completed(&mut self) {
        ffi::FileReader::completed(self);
    }
}

#[cfg(feature = "tls")]
impl From<TlsError> for ffi::ParamError {
    fn from(error: TlsError) -> Self {
        match dnp3::ffi::TlsErrorClass::from(error) {
            dnp3::ffi::TlsErrorClass::InvalidDnsName => Self::InvalidDnsName,
            dnp3::ffi::TlsErrorClass::Other => Self::OtherTlsError,
        }
    }
}

#[cfg(feature = "tls")]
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
            Period::saturating(value.min_connect_delay()),
            Period::saturating(value.max_connect_delay()),
            Period::saturating(value.reconnect_delay()),
        )
    }
}

macro_rules! define_task_from_impl {
    ($name:ident, $system_time_not_available:ident, $read_aborted:ident, $operation_failed:ident) => {
        impl From<TaskErrorKind> for ffi::$name {
            fn from(err: TaskErrorKind) -> Self {
                match err {
                    TaskErrorKind::TooManyRequests => Self::TooManyRequests,
                    TaskErrorKind::NoConnection => Self::NoConnection,
                    TaskErrorKind::UnsupportedResponse => Self::UnsupportedResponse,
                    TaskErrorKind::BadResponse => Self::BadResponse,
                    TaskErrorKind::UnsupportedOrBadResponse => Self::UnsupportedOrBadResponse,
                    TaskErrorKind::ResponseTimeout => Self::ResponseTimeout,
                    TaskErrorKind::WriteError => Self::WriteError,
                    TaskErrorKind::AssociationRemoved => Self::AssociationRemoved,
                    TaskErrorKind::Shutdown => Self::Shutdown,
                    TaskErrorKind::BadEncoding => Self::BadEncoding,
                    TaskErrorKind::IinError => Self::IinError,
                    TaskErrorKind::SystemTimeNotAvailable => Self::$system_time_not_available,
                    TaskErrorKind::ReadAborted => Self::$read_aborted,
                    TaskErrorKind::OperationFailed => Self::$operation_failed,
                    // a kind added before the bindings have a value for it
                    _ => Self::NoConnection,
                }
            }
        }

        impl From<TaskError> for ffi::$name {
            fn from(err: TaskError) -> Self {
                err.kind().into()
            }
        }
    };
}

// only a time sync reports SystemTimeNotAvailable; the other errors keep the mapping it had before it
// was a separate variant. Only a read reports ReadAborted; the errors of other tasks never see it,
// and map it as an unknown kind. Only the master application sees OperationFailed: a requester's
// error names the failure itself, so the other errors keep the mapping it had before
define_task_from_impl!(CommandError, BadResponse, NoConnection, BadResponse);
define_task_from_impl!(
    TimeSyncError,
    SystemTimeNotAvailable,
    NoConnection,
    BadResponse
);
define_task_from_impl!(RestartError, BadResponse, NoConnection, BadResponse);
define_task_from_impl!(ReadError, BadResponse, ReadAborted, BadResponse);
define_task_from_impl!(LinkStatusError, BadResponse, NoConnection, BadResponse);
define_task_from_impl!(
    TaskError,
    SystemTimeNotAvailable,
    ReadAborted,
    OperationFailed
);
define_task_from_impl!(EmptyResponseError, BadResponse, NoConnection, BadResponse);
define_task_from_impl!(FileError, BadResponse, NoConnection, BadResponse);

impl From<ffi::FileReadConfig> for FileReadConfig {
    fn from(value: ffi::FileReadConfig) -> Self {
        Self::new()
            .max_block_size(value.max_block_size)
            .max_file_size(value.max_file_size as usize)
    }
}

impl From<ffi::DirReadConfig> for FileReadConfig {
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
