// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::ffi::{CStr, CString};
use std::future::{Future, ready};
use std::num::{NonZeroU16, NonZeroUsize};
use std::str::Utf8Error;
use std::time::Duration;

use dnp3::app::{
    BufferSize, ConnectStrategy, Listener, Period, PermissionSet, Permissions, RetryStrategy,
    Timestamp,
};
use dnp3::ffi::{MasterHandle, requests, update_master_config};
use dnp3::link::{EndpointAddress, SpecialAddressError};
use dnp3::master::*;
use dnp3::tcp::ClientState;

use crate::ffi::ParamError;
use crate::handler::Application;
use crate::slot::Config;
use crate::{ByteIterator, ffi, with_tls};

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
    unsafe { iter.as_mut() }?.next()
}

pub struct MasterChannel {
    runtime: crate::runtime::RuntimeHandle,
    handle: MasterHandle<Application>,
}

impl MasterChannel {
    pub(crate) fn create(
        runtime: crate::runtime::RuntimeHandle,
        handle: MasterHandle<Application>,
    ) -> *mut Self {
        Box::into_raw(Box::new(Self { runtime, handle }))
    }
}

/// Builds the channel's master and spawns it with no associations, which the bindings add later
fn spawn_stream_master(
    runtime: crate::runtime::RuntimeHandle,
    config: MasterChannelConfig,
    terminal: impl FnOnce(MasterBuilder<Application>) -> MasterTask<Application>,
) -> Result<*mut MasterChannel, ffi::ParamError> {
    let (builder, channel) = MasterBuilder::new(config);
    runtime.spawn(terminal(builder).run())?;
    Ok(MasterChannel::create(
        runtime,
        MasterHandle::Stream(channel),
    ))
}

pub(crate) unsafe fn master_channel_config_create(
    address: u16,
) -> Result<*mut crate::MasterChannelConfig, ParamError> {
    let address = EndpointAddress::try_new(address)?;
    Ok(Config::create(MasterChannelConfig::new(MasterConfig::new(
        address,
    ))))
}

pub(crate) unsafe fn master_channel_config_destroy(instance: *mut crate::MasterChannelConfig) {
    unsafe { Config::destroy(instance) }
}

pub(crate) unsafe fn master_channel_config_set_decode_level(
    instance: *mut crate::MasterChannelConfig,
    value: ffi::DecodeLevel,
) {
    let value = value.into();
    unsafe { Config::set(instance, |x| x.decode_level(value)) };
}

pub(crate) unsafe fn master_channel_config_set_tx_buffer_size(
    instance: *mut crate::MasterChannelConfig,
    value: u16,
) {
    let size = BufferSize::saturating(value.into());
    unsafe {
        Config::set(instance, |x| {
            update_master_config(x, |m| m.tx_buffer_size(size))
        })
    };
}

pub(crate) unsafe fn master_channel_config_set_rx_buffer_size(
    instance: *mut crate::MasterChannelConfig,
    value: u16,
) {
    let size = BufferSize::saturating(value.into());
    unsafe {
        Config::set(instance, |x| {
            update_master_config(x, |m| m.rx_buffer_size(size))
        })
    };
}

pub(crate) unsafe fn master_channel_config_set_max_queued_requests(
    instance: *mut crate::MasterChannelConfig,
    value: u16,
) {
    let size = NonZeroUsize::new(value.into()).unwrap_or(NonZeroUsize::MIN);
    unsafe { Config::set(instance, |x| x.request_queue_size(size)) };
}

pub(crate) unsafe fn master_channel_config_set_write_timeout(
    instance: *mut crate::MasterChannelConfig,
    value: Duration,
) {
    let timeout = Period::saturating(value);
    unsafe { Config::set(instance, |x| x.write_timeout(timeout)) };
}

pub(crate) unsafe fn master_channel_config_set_parse_zero_length_strings(
    instance: *mut crate::MasterChannelConfig,
    value: bool,
) {
    unsafe {
        Config::set(instance, |x| {
            update_master_config(x, |m| m.parse_zero_length_strings(value))
        })
    };
}

pub(crate) unsafe fn master_channel_create_tcp_client(
    runtime: *mut crate::runtime::Runtime,
    client: *mut crate::TcpClientConfig,
    config: *mut crate::MasterChannelConfig,
    listener: ffi::ClientStateListener,
) -> Result<*mut MasterChannel, ParamError> {
    let runtime = unsafe { crate::runtime_handle(runtime) }?;
    let client = unsafe { Config::copy(client) }?.client(listener);
    let config = unsafe { Config::copy(config) }?;
    spawn_stream_master(runtime, config, |builder| builder.tcp_client(client))
}

pub(crate) unsafe fn master_channel_create_tls_client(
    runtime: *mut crate::runtime::Runtime,
    client: *mut crate::TcpClientConfig,
    tls: *mut crate::TlsClientConfig,
    config: *mut crate::MasterChannelConfig,
    listener: ffi::ClientStateListener,
) -> Result<*mut MasterChannel, ParamError> {
    let runtime = unsafe { crate::runtime_handle(runtime) }?;
    let client = with_tls(unsafe { Config::copy(client) }?.client(listener), unsafe {
        Config::copy(tls)
    }?);
    let config = unsafe { Config::copy(config) }?;
    spawn_stream_master(runtime, config, |builder| builder.tcp_client(client))
}

pub(crate) unsafe fn master_channel_create_serial(
    runtime: *mut crate::runtime::Runtime,
    port: *mut crate::SerialPortConfig,
    config: *mut crate::MasterChannelConfig,
    listener: ffi::PortStateListener,
) -> Result<*mut MasterChannel, ParamError> {
    let runtime = unsafe { crate::runtime_handle(runtime) }?;
    let port = unsafe { Config::copy(port) }?;
    let config = unsafe { Config::copy(config) }?;
    spawn_stream_master(runtime, config, |builder| port.master(builder, listener))
}

pub(crate) unsafe fn master_channel_create_udp(
    runtime: *mut crate::runtime::Runtime,
    udp: *mut crate::MasterUdpConfig,
    config: *mut crate::MasterChannelConfig,
) -> Result<*mut MasterChannel, ParamError> {
    let runtime = unsafe { crate::runtime_handle(runtime) }?;
    let udp = unsafe { Config::copy(udp) }?;
    let config = unsafe { Config::copy(config) }?;
    let (builder, channel) = UdpMasterBuilder::new(config);
    runtime.spawn(builder.udp(udp).run())?;
    Ok(MasterChannel::create(runtime, MasterHandle::Udp(channel)))
}

pub(crate) unsafe fn master_channel_destroy(channel: *mut MasterChannel) {
    if !channel.is_null() {
        let channel = unsafe { Box::from_raw(channel) };
        // stop the master even if something else still holds a handle to it
        channel.handle.shutdown();
    }
}

pub(crate) unsafe fn master_channel_shutdown(channel: *mut MasterChannel) {
    if let Some(channel) = unsafe { channel.as_ref() } {
        channel.handle.shutdown();
    }
}

pub(crate) unsafe fn master_channel_enable(channel: *mut crate::MasterChannel) {
    if let Some(channel) = unsafe { channel.as_ref() } {
        channel.handle.enable();
    }
}

pub(crate) unsafe fn master_channel_disable(channel: *mut crate::MasterChannel) {
    if let Some(channel) = unsafe { channel.as_ref() } {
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
    let channel = unsafe { channel.as_ref() }.ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(address)?;
    let config = unsafe { Config::copy(config) }?;

    let MasterHandle::Stream(stream) = &channel.handle else {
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
    destination_address: &CStr,
    destination_port: u16,
    config: *mut crate::AssociationConfig,
    read_handler: ffi::ReadHandler,
    master_application: ffi::MasterApplication,
) -> Result<ffi::AssociationId, ffi::ParamError> {
    let channel = unsafe { channel.as_ref() }.ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(address)?;
    let config = unsafe { Config::copy(config) }?;
    let destination = crate::transport::socket_addr(destination_address, destination_port)?;

    let MasterHandle::Udp(udp) = &channel.handle else {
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
    unsafe { Config::destroy(instance) }
}

pub(crate) unsafe fn association_config_set_response_timeout(
    instance: *mut crate::AssociationConfig,
    value: Duration,
) {
    let timeout = Period::saturating(value);
    unsafe { Config::set(instance, |x| x.response_timeout(timeout)) };
}

pub(crate) unsafe fn association_config_set_disable_unsol_classes(
    instance: *mut crate::AssociationConfig,
    value: ffi::EventClasses,
) {
    unsafe {
        Config::set(instance, |x| {
            x.disable_unsol_classes(convert_event_classes(&value))
        })
    };
}

pub(crate) unsafe fn association_config_set_enable_unsol_classes(
    instance: *mut crate::AssociationConfig,
    value: ffi::EventClasses,
) {
    unsafe {
        Config::set(instance, |x| {
            x.enable_unsol_classes(convert_event_classes(&value))
        })
    };
}

pub(crate) unsafe fn association_config_set_startup_integrity_classes(
    instance: *mut crate::AssociationConfig,
    value: ffi::Classes,
) {
    unsafe {
        Config::set(instance, |x| {
            x.startup_integrity_classes(convert_classes(&value))
        })
    };
}

pub(crate) unsafe fn association_config_set_auto_time_sync(
    instance: *mut crate::AssociationConfig,
    value: ffi::AutoTimeSync,
) {
    unsafe {
        Config::set(instance, |x| {
            x.auto_time_sync(convert_auto_time_sync(&value))
        })
    };
}

pub(crate) unsafe fn association_config_set_auto_tasks_retry_strategy(
    instance: *mut crate::AssociationConfig,
    value: ffi::RetryStrategy,
) {
    unsafe { Config::set(instance, |x| x.auto_tasks_retry_strategy(value.into())) };
}

pub(crate) unsafe fn association_config_set_keep_alive(
    instance: *mut crate::AssociationConfig,
    value: Duration,
) {
    unsafe { Config::set(instance, |x| x.keep_alive(crate::optional_period(value))) };
}

pub(crate) unsafe fn association_config_set_auto_integrity_scan_on_buffer_overflow(
    instance: *mut crate::AssociationConfig,
    value: bool,
) {
    unsafe {
        Config::set(instance, |x| {
            x.auto_integrity_scan_on_buffer_overflow(value)
        })
    };
}

pub(crate) unsafe fn association_config_set_event_scan_on_events_available(
    instance: *mut crate::AssociationConfig,
    value: ffi::EventClasses,
) {
    unsafe {
        Config::set(instance, |x| {
            x.event_scan_on_events_available(convert_event_classes(&value))
        })
    };
}

pub(crate) unsafe fn association_config_set_max_queued_user_requests(
    instance: *mut crate::AssociationConfig,
    value: u16,
) {
    // a limit of 0 can't be represented, so it's clamped to 1, as the channel's request queue
    // size is
    let value = NonZeroU16::new(value).unwrap_or(NonZeroU16::MIN);
    unsafe { Config::set(instance, |x| x.max_queued_user_requests(value)) };
}

pub(crate) unsafe fn master_channel_remove_association(
    channel: *mut crate::MasterChannel,
    id: ffi::AssociationId,
) -> Result<(), ffi::ParamError> {
    let channel = unsafe { channel.as_ref() }.ok_or(ffi::ParamError::NullParameter)?;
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
    let channel = unsafe { channel.as_ref() }.ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(id.address)?;
    let request = unsafe { request.as_ref() }.ok_or(ffi::ParamError::NullParameter)?;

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
    let channel = unsafe { channel.as_ref() }.ok_or(ffi::ParamError::NullParameter)?;
    let endpoint = EndpointAddress::try_new(poll.association_id)?;

    let poll = dnp3::ffi::poll(endpoint, poll.id, &channel.handle);

    channel.runtime.block_on(poll.remove())??;

    Ok(())
}

pub(crate) unsafe fn master_channel_demand_poll(
    channel: *mut crate::MasterChannel,
    poll: ffi::PollId,
) -> Result<(), ffi::ParamError> {
    let channel = unsafe { channel.as_ref() }.ok_or(ffi::ParamError::NullParameter)?;
    let endpoint = EndpointAddress::try_new(poll.association_id)?;

    requests::demand_poll(&channel.handle, endpoint, poll.id)?;

    Ok(())
}

pub(crate) unsafe fn master_channel_read(
    channel: *mut crate::MasterChannel,
    association: ffi::AssociationId,
    request: *mut crate::ReadRequest,
    callback: ffi::ReadTaskCallback,
) -> Result<(), ffi::ParamError> {
    let channel = unsafe { channel.as_ref() }.ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(association.address)?;
    let request = unsafe { request.as_ref() }
        .ok_or(ffi::ParamError::NullParameter)?
        .clone_inner();

    requests::read(&channel.handle, address, request, |result| {
        callback.complete(result)
    })?;
    Ok(())
}

pub(crate) unsafe fn master_channel_write_dead_bands(
    channel: *mut crate::MasterChannel,
    association: ffi::AssociationId,
    request: *mut crate::WriteDeadBandRequest,
    callback: ffi::EmptyResponseCallback,
) -> Result<(), ffi::ParamError> {
    let channel = unsafe { channel.as_ref() }.ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(association.address)?;
    let request = unsafe { request.as_mut() }.ok_or(ffi::ParamError::NullParameter)?;
    requests::write_dead_bands(
        &channel.handle,
        address,
        || request.build(),
        |result| callback.complete(result),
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
    let channel = unsafe { channel.as_ref() }.ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(association.address)?;
    let function: dnp3::app::FunctionCode = function.into();
    let request = unsafe { request.as_ref() }
        .ok_or(ffi::ParamError::NullParameter)?
        .clone_inner();
    requests::send_and_expect_empty_response(
        &channel.handle,
        address,
        function,
        request,
        |result| callback.complete(result),
    )?;
    Ok(())
}

pub(crate) unsafe fn master_channel_read_with_handler(
    channel: *mut crate::MasterChannel,
    association: ffi::AssociationId,
    request: *mut crate::ReadRequest,
    handler: ffi::ReadHandler,
    callback: ffi::ReadTaskCallback,
) -> Result<(), ffi::ParamError> {
    let channel = unsafe { channel.as_ref() }.ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(association.address)?;
    let request = unsafe { request.as_ref() }
        .ok_or(ffi::ParamError::NullParameter)?
        .clone_inner();

    requests::read_with_handler(&channel.handle, address, request, handler, |result| {
        callback.complete(result)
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
    let channel = unsafe { channel.as_ref() }.ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(association.address)?;
    let headers = unsafe { commands.as_ref() }
        .ok_or(ffi::ParamError::NullParameter)?
        .clone()
        .build();

    requests::operate(&channel.handle, address, mode.into(), headers, |result| {
        callback.complete(result)
    })?;
    Ok(())
}

pub(crate) unsafe fn master_channel_operate_no_ack(
    channel: *mut crate::MasterChannel,
    association: ffi::AssociationId,
    commands: *mut crate::CommandSet,
    callback: ffi::CommandTaskCallback,
) -> Result<(), ffi::ParamError> {
    let channel = unsafe { channel.as_ref() }.ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(association.address)?;
    let headers = unsafe { commands.as_ref() }
        .ok_or(ffi::ParamError::NullParameter)?
        .clone()
        .build();

    requests::operate_no_ack(&channel.handle, address, headers, |res| {
        callback.complete(res.map_err(CommandError::from))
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
            _ => Self::InternalError,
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
            _ => Self::InternalError,
        }
    }
}

pub(crate) unsafe fn master_channel_synchronize_time(
    channel: *mut crate::MasterChannel,
    association: ffi::AssociationId,
    mode: ffi::TimeSyncMode,
    callback: ffi::TimeSyncTaskCallback,
) -> Result<(), ffi::ParamError> {
    let channel = unsafe { channel.as_ref() }.ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(association.address)?;

    requests::synchronize_time(&channel.handle, address, mode.into(), |result| {
        callback.complete(result)
    })?;
    Ok(())
}

pub(crate) unsafe fn master_channel_cold_restart(
    channel: *mut crate::MasterChannel,
    association: ffi::AssociationId,
    callback: ffi::RestartTaskCallback,
) -> Result<(), ffi::ParamError> {
    let channel = unsafe { channel.as_ref() }.ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(association.address)?;

    requests::cold_restart(&channel.handle, address, |result| callback.complete(result))?;
    Ok(())
}

pub(crate) unsafe fn master_channel_warm_restart(
    channel: *mut crate::MasterChannel,
    association: ffi::AssociationId,
    callback: ffi::RestartTaskCallback,
) -> Result<(), ffi::ParamError> {
    let channel = unsafe { channel.as_ref() }.ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(association.address)?;

    requests::warm_restart(&channel.handle, address, |result| callback.complete(result))?;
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
    unsafe {
        master_channel_read_file_internal(
            channel,
            association,
            remote_file_path,
            config,
            reader,
            None,
        )
    }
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

    unsafe {
        master_channel_read_file_internal(
            channel,
            association,
            remote_file_path,
            config,
            reader,
            Some(credentials),
        )
    }
}

unsafe fn master_channel_read_file_internal(
    channel: *mut crate::MasterChannel,
    association: ffi::AssociationId,
    remote_file_path: &CStr,
    config: ffi::FileReadConfig,
    reader: ffi::FileReader,
    credentials: Option<dnp3::master::FileCredentials>,
) -> Result<(), ffi::ParamError> {
    let channel = unsafe { channel.as_ref() }.ok_or(ffi::ParamError::NullParameter)?;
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
    unsafe {
        master_channel_read_directory_generic(
            channel,
            association,
            dir_path,
            config,
            callback,
            None,
        )
    }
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

    unsafe {
        master_channel_read_directory_generic(
            channel,
            association,
            dir_path,
            config,
            callback,
            Some(credentials),
        )
    }
}

unsafe fn master_channel_read_directory_generic(
    channel: *mut crate::MasterChannel,
    association: ffi::AssociationId,
    dir_path: &CStr,
    config: ffi::DirReadConfig,
    callback: ffi::ReadDirectoryCallback,
    credentials: Option<FileCredentials>,
) -> Result<(), ffi::ParamError> {
    let channel = unsafe { channel.as_ref() }.ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(association.address)?;
    let dir_path = dir_path.to_str()?.to_string();

    let config = config.into();
    requests::read_directory(
        &channel.handle,
        address,
        dir_path,
        config,
        credentials,
        |result| callback.complete(result),
    )?;
    Ok(())
}

pub(crate) unsafe fn master_channel_get_file_info(
    channel: *mut crate::MasterChannel,
    association: ffi::AssociationId,
    file_name: &CStr,
    callback: ffi::FileInfoCallback,
) -> Result<(), ffi::ParamError> {
    let channel = unsafe { channel.as_ref() }.ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(association.address)?;
    let file_name = file_name.to_str()?.to_string();

    requests::get_file_info(&channel.handle, address, file_name, |result| {
        callback.complete(result)
    })?;
    Ok(())
}

pub(crate) unsafe fn master_channel_get_file_auth_key(
    channel: *mut crate::MasterChannel,
    association: ffi::AssociationId,
    user_name: &CStr,
    password: &CStr,
    callback: ffi::FileAuthCallback,
) -> Result<(), ffi::ParamError> {
    let channel = unsafe { channel.as_ref() }.ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(association.address)?;

    let credentials = credentials(user_name, password)?;

    requests::get_file_auth_key(&channel.handle, address, credentials, |result| {
        callback.complete(result)
    })?;
    Ok(())
}

pub(crate) unsafe fn open_file_request_create(
    file_name: &CStr,
    file_mode: ffi::FileMode,
    permissions: ffi::Permissions,
) -> Result<*mut crate::OpenFileRequest, ParamError> {
    let mode = match file_mode {
        ffi::FileMode::Write => OpenMode::Write,
        ffi::FileMode::Append => OpenMode::Append,
    };
    let request = OpenFileRequest::new(file_name.to_str()?, mode, permissions.into());
    Ok(Config::create(request))
}

pub(crate) unsafe fn open_file_request_destroy(instance: *mut crate::OpenFileRequest) {
    unsafe { Config::destroy(instance) }
}

pub(crate) unsafe fn open_file_request_set_auth_key(
    instance: *mut crate::OpenFileRequest,
    value: u32,
) {
    unsafe { Config::set(instance, |x| x.auth_key(AuthKey::new(value))) };
}

pub(crate) unsafe fn open_file_request_set_file_size(
    instance: *mut crate::OpenFileRequest,
    value: u32,
) {
    unsafe { Config::set(instance, |x| x.file_size(value)) };
}

pub(crate) unsafe fn open_file_request_set_time_created(
    instance: *mut crate::OpenFileRequest,
    value: u64,
) {
    unsafe { Config::set(instance, |x| x.time_created(Timestamp::new(value))) };
}

pub(crate) unsafe fn open_file_request_set_max_block_size(
    instance: *mut crate::OpenFileRequest,
    value: u16,
) {
    unsafe { Config::set(instance, |x| x.max_block_size(value)) };
}

pub(crate) unsafe fn master_channel_open_file(
    channel: *mut crate::MasterChannel,
    association: ffi::AssociationId,
    request: *mut crate::OpenFileRequest,
    callback: ffi::FileOpenCallback,
) -> Result<(), ffi::ParamError> {
    let channel = unsafe { channel.as_ref() }.ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(association.address)?;
    let request = unsafe { Config::copy(request) }?;
    requests::open_file(&channel.handle, address, request, |result| {
        callback.complete(result)
    })?;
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
    let channel = unsafe { channel.as_ref() }.ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(association.address)?;
    let block_data = &unsafe { block_data.as_ref() }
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
        |result| callback.complete(result),
    )?;
    Ok(())
}

pub(crate) unsafe fn master_channel_close_file(
    channel: *mut MasterChannel,
    association: ffi::AssociationId,
    file_handle: u32,
    callback: ffi::FileOperationCallback,
) -> Result<(), ffi::ParamError> {
    let channel = unsafe { channel.as_ref() }.ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(association.address)?;
    let handle = FileHandle::new(file_handle);
    requests::close_file(&channel.handle, address, handle, |result| {
        callback.complete(result)
    })?;
    Ok(())
}

pub(crate) unsafe fn master_channel_check_link_status(
    channel: *mut MasterChannel,
    association: ffi::AssociationId,
    callback: ffi::LinkStatusCallback,
) -> Result<(), ffi::ParamError> {
    let channel = unsafe { channel.as_ref() }.ok_or(ffi::ParamError::NullParameter)?;
    let address = EndpointAddress::try_new(association.address)?;

    requests::check_link_status(&channel.handle, address, |result| callback.complete(result))?;
    Ok(())
}

pub(crate) unsafe fn master_channel_set_decode_level(
    channel: *mut MasterChannel,
    level: ffi::DecodeLevel,
) {
    if let Some(channel) = unsafe { channel.as_ref() } {
        channel.handle.set_decode_level(level.into());
    }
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
    async fn update(&mut self, value: ClientState) {
        self.on_change(value.into());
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

impl From<Utf8Error> for ffi::ParamError {
    fn from(_: Utf8Error) -> Self {
        Self::InvalidUtf8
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
            AssociationErrorKind::Shutdown => Self::Shutdown,
            AssociationErrorKind::DuplicateAddress => Self::AssociationDuplicateAddress,
            // a kind added before the bindings have a value for it
            _ => Self::NoSupport,
        }
    }
}

impl From<PollError> for ffi::ParamError {
    fn from(error: PollError) -> Self {
        match error.kind() {
            PollErrorKind::Shutdown => Self::Shutdown,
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
                    TaskErrorKind::Io => Self::IoError,
                    TaskErrorKind::BadFrame => Self::BadFraming,
                    TaskErrorKind::Internal => Self::InternalError,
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
                    _ => Self::InternalError,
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
// so there it could only be a bug in the library. Only the master application sees OperationFailed:
// a requester's error names the failure itself, so the other errors keep the mapping it had before
define_task_from_impl!(CommandError, BadResponse, InternalError, BadResponse);
define_task_from_impl!(
    TimeSyncError,
    SystemTimeNotAvailable,
    InternalError,
    BadResponse
);
define_task_from_impl!(RestartError, BadResponse, InternalError, BadResponse);
define_task_from_impl!(ReadError, BadResponse, ReadAborted, BadResponse);
define_task_from_impl!(LinkStatusError, BadResponse, InternalError, BadResponse);
define_task_from_impl!(
    TaskError,
    SystemTimeNotAvailable,
    ReadAborted,
    OperationFailed
);
define_task_from_impl!(EmptyResponseError, BadResponse, InternalError, BadResponse);
define_task_from_impl!(FileError, BadResponse, InternalError, BadResponse);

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
