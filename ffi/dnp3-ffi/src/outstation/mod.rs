// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::ffi::CStr;
use std::net::AddrParseError;
use std::num::NonZeroU16;
use std::time::Duration;

use dnp3::app::{BufferSize, Listener, Period};
use dnp3::link::{EndpointAddress, LinkErrorMode, LinkReadMode};
use dnp3::outstation::database::{ClassZeroConfig, DatabaseConfig, EventBufferConfig};
use dnp3::outstation::{
    ConnectionState, OutstationBuilder, OutstationChannel as ChannelHandle,
    OutstationChannelConfig, OutstationConfig, OutstationError, OutstationHandle, OutstationTask,
    UnsolicitedHold,
};
#[cfg(feature = "tls")]
use dnp3::tcp::tls::TlsServerConfig;
use dnp3::tcp::{FilterError, Server, ServerHandle};
use dnp3::udp::{OutstationUdpConfig, UdpSocketMode};

pub use database::*;
pub use struct_constructors::*;

use crate::slot::{Config, Slot};
use crate::{ffi, with_tls, Runtime};

mod adapters;
mod database;
mod struct_constructors;

/// What a binding's `outstation_server_builder` holds: the server, and the tasks of its channels, which
/// starting the server spawns
pub struct ServerBuilder {
    server: Server,
    channels: Vec<OutstationTask<adapters::Application>>,
}

/// What a binding's `outstation_channel_builder` holds: the builder of a channel, and the handle that
/// controls the channel, which creating the channel returns
pub struct ChannelBuilder {
    builder: OutstationBuilder<adapters::Application>,
    channel: ChannelHandle,
}

impl ChannelBuilder {
    fn new() -> Self {
        let (builder, channel) = OutstationBuilder::new(OutstationChannelConfig::default());
        Self { builder, channel }
    }

    /// Replace the channel's settings with what `change` makes of them
    fn update_config<F: FnOnce(OutstationChannelConfig) -> OutstationChannelConfig>(
        &mut self,
        change: F,
    ) {
        dnp3::ffi::update_channel_config(&mut self.builder, change)
    }
}

/// One outstation of a channel: the handle to its database, which keeps the channel running
pub type Outstation = OutstationHandle;

/// Control of a channel
pub type OutstationChannel = ChannelHandle;

/// A running server, which stops when this is dropped
pub type OutstationServer = ServerHandle;

pub(crate) unsafe fn outstation_server_builder_create(
    tcp: *mut crate::TcpServerConfig,
    link_error_mode: ffi::LinkErrorMode,
) -> Result<*mut crate::OutstationServerBuilder, ffi::ParamError> {
    let tcp = Config::copy(tcp)?.server();
    Ok(Slot::create(ServerBuilder {
        server: Server::new(tcp, link_error_mode.into()),
        channels: Vec::new(),
    }))
}

pub(crate) unsafe fn outstation_server_builder_destroy(
    instance: *mut crate::OutstationServerBuilder,
) {
    Slot::destroy(instance)
}

#[cfg(not(feature = "tls"))]
pub(crate) unsafe fn outstation_server_builder_set_max_handshakes(
    _instance: *mut crate::OutstationServerBuilder,
    _value: u16,
) {
}

#[cfg(feature = "tls")]
pub(crate) unsafe fn outstation_server_builder_set_max_handshakes(
    instance: *mut crate::OutstationServerBuilder,
    value: u16,
) {
    let value = std::num::NonZeroUsize::new(value.into()).unwrap_or(std::num::NonZeroUsize::MIN);
    // returns nothing, so a null or used-up builder is ignored
    let _ = Slot::with(instance, |x| x.server.max_handshakes(value));
}

pub(crate) unsafe fn outstation_server_builder_add_channel(
    instance: *mut crate::OutstationServerBuilder,
    builder: *mut crate::OutstationChannelBuilder,
    filter: *mut AddressFilter,
    listener: ffi::ConnectionStateListener,
) -> Result<*mut OutstationChannel, ffi::ParamError> {
    let ChannelBuilder { builder, channel } = Slot::take_from(builder)?;
    let filter = filter
        .as_ref()
        .ok_or(ffi::ParamError::NullParameter)?
        .into();
    Slot::with(instance, |x| {
        let task = x.server.add_channel(builder, filter, listener)?;
        x.channels.push(task);
        Ok::<_, FilterError>(())
    })??;
    Ok(Box::into_raw(Box::new(channel)))
}

pub(crate) unsafe fn outstation_server_start_tcp(
    runtime: *mut Runtime,
    builder: *mut crate::OutstationServerBuilder,
) -> Result<*mut OutstationServer, ffi::ParamError> {
    let builder = Slot::take_from(builder)?;
    start_server(runtime, builder)
}

pub(crate) unsafe fn outstation_server_start_tls(
    runtime: *mut Runtime,
    builder: *mut crate::OutstationServerBuilder,
    tls: ffi::TlsServerConfig,
) -> Result<*mut OutstationServer, ffi::ParamError> {
    let mut builder = Slot::take_from(builder)?;
    set_tls(&mut builder.server, tls)?;
    start_server(runtime, builder)
}

/// Bind the server, then spawn its channels and the task that accepts their connections
unsafe fn start_server(
    runtime: *mut Runtime,
    builder: ServerBuilder,
) -> Result<*mut OutstationServer, ffi::ParamError> {
    let runtime = crate::runtime_handle(runtime)?;
    let ServerBuilder { server, channels } = builder;
    let (handle, task) = runtime.block_on(server.bind())??;
    for channel in channels {
        runtime.spawn(channel.run())?;
    }
    runtime.spawn(task.run())?;
    Ok(Box::into_raw(Box::new(handle)))
}

pub(crate) unsafe fn outstation_server_destroy(server: *mut OutstationServer) {
    if !server.is_null() {
        drop(Box::from_raw(server));
    }
}

pub(crate) unsafe fn outstation_server_get_local_port(server: *mut OutstationServer) -> u16 {
    server
        .as_ref()
        .map_or(0, |server| server.local_addr().port())
}

pub(crate) unsafe fn outstation_server_shutdown(server: *mut OutstationServer) {
    if let Some(server) = server.as_ref() {
        server.shutdown();
    }
}

/// Secure the connections `server` accepts with TLS
#[cfg(feature = "tls")]
fn set_tls(server: &mut Server, config: ffi::TlsServerConfig) -> Result<(), ffi::ParamError> {
    server.tls(tls_server_config(config)?);
    Ok(())
}

#[cfg(not(feature = "tls"))]
fn set_tls(_server: &mut Server, _config: ffi::TlsServerConfig) -> Result<(), ffi::ParamError> {
    Err(ffi::ParamError::NoSupport)
}

#[cfg(feature = "tls")]
fn tls_server_config(config: ffi::TlsServerConfig) -> Result<TlsServerConfig, ffi::ParamError> {
    use std::path::Path;

    let password = match config.password().to_str()? {
        "" => None,
        password => Some(password),
    };

    let peer_cert_path = Path::new(config.peer_cert_path().to_str()?);
    let local_cert_path = Path::new(config.local_cert_path().to_str()?);
    let private_key_path = Path::new(config.private_key_path().to_str()?);
    let min_tls_version: dnp3::tcp::tls::MinTlsVersion = config.min_tls_version().into();

    let config = match config.certificate_mode() {
        ffi::CertificateMode::SelfSigned => TlsServerConfig::self_signed(
            peer_cert_path,
            local_cert_path,
            private_key_path,
            password,
            min_tls_version,
        ),
        ffi::CertificateMode::AuthorityBased => {
            let expected_subject_name = config.dns_name().to_str()?;

            let expected_subject_name =
                if config.allow_client_name_wildcard && expected_subject_name == "*" {
                    None
                } else {
                    Some(expected_subject_name.to_string())
                };

            TlsServerConfig::full_pki(
                expected_subject_name,
                peer_cert_path,
                local_cert_path,
                private_key_path,
                password,
                min_tls_version,
            )
        }
    }
    .inspect_err(|err| tracing::error!("TLS error: {}", err))?;
    Ok(config)
}

pub(crate) unsafe fn outstation_destroy(outstation: *mut Outstation) {
    if !outstation.is_null() {
        drop(Box::from_raw(outstation));
    }
}

pub(crate) unsafe fn outstation_transaction(
    outstation: *mut Outstation,
    callback: ffi::DatabaseTransaction,
) {
    if let Some(outstation) = outstation.as_ref() {
        outstation.transaction(|database| {
            callback.execute(database as *mut _);
        });
    }
}

pub(crate) unsafe fn outstation_channel_create_tcp_client(
    runtime: *mut Runtime,
    client: *mut crate::TcpClientConfig,
    builder: *mut crate::OutstationChannelBuilder,
    listener: ffi::ClientStateListener,
) -> Result<*mut OutstationChannel, ffi::ParamError> {
    create_channel(runtime, builder, |builder| {
        let client = Config::copy(client)?.client(listener);
        Ok(builder.tcp_client(client))
    })
}

pub(crate) unsafe fn outstation_channel_create_tls_client(
    runtime: *mut Runtime,
    client: *mut crate::TcpClientConfig,
    tls: ffi::TlsClientConfig,
    builder: *mut crate::OutstationChannelBuilder,
    listener: ffi::ClientStateListener,
) -> Result<*mut OutstationChannel, ffi::ParamError> {
    create_channel(runtime, builder, |builder| {
        let client = with_tls(Config::copy(client)?.client(listener), tls)?;
        Ok(builder.tcp_client(client))
    })
}

pub(crate) unsafe fn outstation_channel_create_tcp_client_with_handler(
    runtime: *mut Runtime,
    client: *mut crate::TcpHandlerConfig,
    builder: *mut crate::OutstationChannelBuilder,
    handler: ffi::ClientConnectionHandler,
    listener: ffi::ClientStateListener,
) -> Result<*mut OutstationChannel, ffi::ParamError> {
    create_channel(runtime, builder, |builder| {
        let client = Config::copy(client)?.client(handler, listener);
        Ok(builder.tcp_client(client))
    })
}

pub(crate) unsafe fn outstation_channel_create_tls_client_with_handler(
    runtime: *mut Runtime,
    client: *mut crate::TcpHandlerConfig,
    tls: ffi::TlsClientConfig,
    builder: *mut crate::OutstationChannelBuilder,
    handler: ffi::ClientConnectionHandler,
    listener: ffi::ClientStateListener,
) -> Result<*mut OutstationChannel, ffi::ParamError> {
    create_channel(runtime, builder, |builder| {
        let client = with_tls(Config::copy(client)?.client(handler, listener), tls)?;
        Ok(builder.tcp_client(client))
    })
}

pub(crate) unsafe fn outstation_channel_create_serial(
    runtime: *mut Runtime,
    port: *mut crate::SerialPortConfig,
    builder: *mut crate::OutstationChannelBuilder,
    listener: ffi::PortStateListener,
) -> Result<*mut OutstationChannel, ffi::ParamError> {
    create_channel(runtime, builder, |builder| {
        let port = Config::copy(port)?;
        Ok(port.outstation(builder, listener))
    })
}

pub(crate) unsafe fn outstation_channel_create_udp(
    runtime: *mut Runtime,
    udp: *mut crate::OutstationUdpConfig,
    builder: *mut crate::OutstationChannelBuilder,
) -> Result<*mut OutstationChannel, ffi::ParamError> {
    create_channel(runtime, builder, |builder| {
        let udp = Config::copy(udp)?;
        Ok(builder.udp(udp))
    })
}

pub(crate) unsafe fn outstation_channel_destroy(channel: *mut OutstationChannel) {
    if !channel.is_null() {
        drop(Box::from_raw(channel));
    }
}

pub(crate) unsafe fn outstation_channel_shutdown(channel: *mut OutstationChannel) {
    if let Some(channel) = channel.as_ref() {
        channel.shutdown();
    }
}

pub(crate) unsafe fn outstation_channel_set_decode_level(
    channel: *mut OutstationChannel,
    level: ffi::DecodeLevel,
) -> Result<(), ffi::ParamError> {
    let channel = channel.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    channel.set_decode_level(level.into());
    Ok(())
}

pub(crate) unsafe fn outstation_channel_enable(channel: *mut OutstationChannel) {
    if let Some(channel) = channel.as_ref() {
        channel.enable();
    }
}

pub(crate) unsafe fn outstation_channel_disable(channel: *mut OutstationChannel) {
    if let Some(channel) = channel.as_ref() {
        channel.disable();
    }
}

/// Create a channel from `builder`, with the task `connect` makes of it
///
/// The call uses up the builder, whatever it returns.
unsafe fn create_channel<F>(
    runtime: *mut Runtime,
    builder: *mut crate::OutstationChannelBuilder,
    connect: F,
) -> Result<*mut OutstationChannel, ffi::ParamError>
where
    F: FnOnce(
        OutstationBuilder<adapters::Application>,
    ) -> Result<OutstationTask<adapters::Application>, ffi::ParamError>,
{
    let ChannelBuilder { builder, channel } = Slot::take_from(builder)?;
    let runtime = crate::runtime_handle(runtime)?;
    runtime.spawn(connect(builder)?.run())?;
    Ok(Box::into_raw(Box::new(channel)))
}

pub(crate) unsafe fn outstation_channel_builder_create() -> *mut crate::OutstationChannelBuilder {
    Slot::create(ChannelBuilder::new())
}

pub(crate) unsafe fn outstation_channel_builder_destroy(
    instance: *mut crate::OutstationChannelBuilder,
) {
    Slot::destroy(instance)
}

pub(crate) unsafe fn outstation_channel_builder_set_decode_level(
    instance: *mut crate::OutstationChannelBuilder,
    value: ffi::DecodeLevel,
) {
    let value = value.into();
    // returns nothing, so a null or used-up builder is ignored, here and in the other setters
    let _ = Slot::with(instance, |x| x.channel.set_decode_level(value));
}

pub(crate) unsafe fn outstation_channel_builder_set_write_timeout(
    instance: *mut crate::OutstationChannelBuilder,
    value: Duration,
) {
    let timeout = Period::saturating(value);
    let _ = Slot::with(instance, |x| x.update_config(|c| c.write_timeout(timeout)));
}

pub(crate) unsafe fn outstation_channel_builder_set_rx_buffer_size(
    instance: *mut crate::OutstationChannelBuilder,
    value: u16,
) {
    let size = BufferSize::saturating(value.into());
    let _ = Slot::with(instance, |x| x.update_config(|c| c.rx_buffer_size(size)));
}

pub(crate) unsafe fn outstation_channel_builder_set_keep_alive(
    instance: *mut crate::OutstationChannelBuilder,
    value: Duration,
) {
    let keep_alive = crate::keep_alive(value);
    let _ = Slot::with(instance, |x| x.update_config(|c| c.keep_alive(keep_alive)));
}

pub(crate) unsafe fn outstation_channel_builder_add_outstation(
    instance: *mut crate::OutstationChannelBuilder,
    config: *mut crate::OutstationConfig,
    database: *mut crate::DatabaseConfig,
    application: ffi::OutstationApplication,
) -> Result<*mut Outstation, ffi::ParamError> {
    // the builder is checked first, so a consumed one reports that before a bad argument does.
    // It is out of its class while the callbacks of a refused outstation drop, which runs foreign
    // code
    let handle = Slot::with(instance, |x| {
        let config = Config::copy(config)?;
        let database = DatabaseHandle::new(Database::new(Config::copy(database)?));
        let application = adapters::Application::new(application, database.clone());
        let handle = dnp3::ffi::add_outstation(&mut x.builder, config, database, application)?;
        Ok::<_, ffi::ParamError>(handle)
    })??;
    Ok(Box::into_raw(Box::new(handle)))
}

pub(crate) unsafe fn outstation_udp_config_create(
    local: &CStr,
    remote: &CStr,
) -> Result<*mut crate::OutstationUdpConfig, ffi::ParamError> {
    let local = local.to_str()?.parse()?;
    let remote = remote.to_str()?.parse()?;
    Ok(Config::create(OutstationUdpConfig::new(local, remote)))
}

pub(crate) unsafe fn outstation_udp_config_destroy(instance: *mut crate::OutstationUdpConfig) {
    Config::destroy(instance)
}

pub(crate) unsafe fn outstation_udp_config_set_socket_mode(
    instance: *mut crate::OutstationUdpConfig,
    value: ffi::UdpSocketMode,
) {
    let _ = Config::update(instance, |x| x.socket_mode(value.into()));
}

pub(crate) unsafe fn outstation_udp_config_set_read_mode(
    instance: *mut crate::OutstationUdpConfig,
    value: ffi::LinkReadMode,
) {
    let _ = Config::update(instance, |x| x.read_mode(value.into()));
}

pub(crate) unsafe fn outstation_udp_config_set_retry_strategy(
    instance: *mut crate::OutstationUdpConfig,
    value: ffi::RetryStrategy,
) {
    let _ = Config::update(instance, |x| x.retry(value.into()));
}

pub(crate) unsafe fn outstation_config_create(
    outstation_address: u16,
    master_address: u16,
) -> Result<*mut crate::OutstationConfig, ffi::ParamError> {
    let outstation = EndpointAddress::try_new(outstation_address)?;
    let master = EndpointAddress::try_new(master_address)?;
    Ok(Config::create(
        OutstationConfig::new(outstation).master_address(master),
    ))
}

pub(crate) unsafe fn outstation_config_destroy(instance: *mut crate::OutstationConfig) {
    Config::destroy(instance)
}

pub(crate) unsafe fn outstation_config_set_solicited_buffer_size(
    instance: *mut crate::OutstationConfig,
    value: u16,
) -> Result<(), ffi::ParamError> {
    let size = BufferSize::saturating(value.into());
    Config::update(instance, |x| x.solicited_buffer_size(size))
}

pub(crate) unsafe fn outstation_config_set_unsolicited_buffer_size(
    instance: *mut crate::OutstationConfig,
    value: u16,
) -> Result<(), ffi::ParamError> {
    let size = BufferSize::saturating(value.into());
    Config::update(instance, |x| x.unsolicited_buffer_size(size))
}

pub(crate) unsafe fn outstation_config_set_confirm_timeout(
    instance: *mut crate::OutstationConfig,
    value: Duration,
) -> Result<(), ffi::ParamError> {
    let timeout = Period::saturating(value);
    Config::update(instance, |x| x.confirm_timeout(timeout))
}

pub(crate) unsafe fn outstation_config_set_select_timeout(
    instance: *mut crate::OutstationConfig,
    value: Duration,
) -> Result<(), ffi::ParamError> {
    let timeout = Period::saturating(value);
    Config::update(instance, |x| x.select_timeout(timeout))
}

pub(crate) unsafe fn outstation_config_set_respond_to_self_address(
    instance: *mut crate::OutstationConfig,
    value: bool,
) -> Result<(), ffi::ParamError> {
    Config::update(instance, |x| x.respond_to_self_address(value))
}

pub(crate) unsafe fn outstation_config_set_process_broadcast(
    instance: *mut crate::OutstationConfig,
    value: bool,
) -> Result<(), ffi::ParamError> {
    Config::update(instance, |x| x.process_broadcast(value))
}

pub(crate) unsafe fn outstation_config_set_support_unsolicited(
    instance: *mut crate::OutstationConfig,
    value: bool,
) -> Result<(), ffi::ParamError> {
    Config::update(instance, |x| x.support_unsolicited(value))
}

pub(crate) unsafe fn outstation_config_set_respond_to_any_master(
    instance: *mut crate::OutstationConfig,
    value: bool,
) -> Result<(), ffi::ParamError> {
    Config::update(instance, |x| x.respond_to_any_master(value))
}

pub(crate) unsafe fn outstation_config_set_max_unsolicited_retries(
    instance: *mut crate::OutstationConfig,
    value: u32,
) -> Result<(), ffi::ParamError> {
    // the maximum means no limit, as it did when this was a struct field
    let value = (value != u32::MAX).then(|| usize::try_from(value).unwrap_or(usize::MAX));
    Config::update(instance, |x| x.max_unsolicited_retries(value))
}

pub(crate) unsafe fn outstation_config_set_unsolicited_retry_delay(
    instance: *mut crate::OutstationConfig,
    value: Duration,
) -> Result<(), ffi::ParamError> {
    // a delay shorter than a period's minimum is raised to it
    Config::update(instance, |x| {
        x.unsolicited_retry_delay(Period::saturating(value))
    })
}

pub(crate) unsafe fn outstation_config_set_unsolicited_hold(
    instance: *mut crate::OutstationConfig,
    hold: Duration,
    count: u16,
) -> Result<(), ffi::ParamError> {
    // a hold of 0 sends at once and ignores the count; a hold shorter than a period's minimum is
    // raised to it
    let hold = (!hold.is_zero()).then(|| {
        let hold = UnsolicitedHold::new(Period::saturating(hold));
        match NonZeroU16::new(count) {
            Some(count) => hold.or_count(count),
            None => hold,
        }
    });
    Config::update(instance, |x| x.unsolicited_hold(hold))
}

pub(crate) unsafe fn outstation_config_set_max_controls_per_request(
    instance: *mut crate::OutstationConfig,
    value: u16,
) -> Result<(), ffi::ParamError> {
    // the maximum means no limit, as it did when this was a struct field
    let value = (value != u16::MAX).then_some(value);
    Config::update(instance, |x| x.max_controls_per_request(value))
}

pub(crate) unsafe fn outstation_config_set_max_non_read_headers(
    instance: *mut crate::OutstationConfig,
    value: u16,
) -> Result<(), ffi::ParamError> {
    Config::update(instance, |x| x.max_non_read_headers(value))
}

pub(crate) unsafe fn outstation_config_set_parse_zero_length_strings(
    instance: *mut crate::OutstationConfig,
    value: bool,
) -> Result<(), ffi::ParamError> {
    Config::update(instance, |x| x.parse_zero_length_strings(value))
}

pub(crate) unsafe fn database_config_create(
    event_buffer_config: ffi::EventBufferConfig,
) -> *mut crate::DatabaseConfig {
    Config::create(DatabaseConfig::new((&event_buffer_config).into()))
}

pub(crate) unsafe fn database_config_destroy(instance: *mut crate::DatabaseConfig) {
    Config::destroy(instance)
}

pub(crate) unsafe fn database_config_set_class_zero(
    instance: *mut crate::DatabaseConfig,
    value: ffi::ClassZeroConfig,
) -> Result<(), ffi::ParamError> {
    Config::update(instance, |x| x.class_zero(value.into()))
}

pub(crate) unsafe fn database_config_set_max_read_selection(
    instance: *mut crate::DatabaseConfig,
    value: u16,
) -> Result<(), ffi::ParamError> {
    Config::update(instance, |x| x.max_read_selection(value))
}

impl Listener<ConnectionState> for ffi::ConnectionStateListener {
    async fn update(&mut self, value: ConnectionState) {
        self.on_change(value.into());
    }
}

impl From<ffi::UdpSocketMode> for UdpSocketMode {
    fn from(value: ffi::UdpSocketMode) -> Self {
        match value {
            ffi::UdpSocketMode::OneToOne => UdpSocketMode::OneToOne,
            ffi::UdpSocketMode::OneToMany => UdpSocketMode::OneToMany,
        }
    }
}

impl From<ConnectionState> for ffi::ConnectionState {
    fn from(x: ConnectionState) -> Self {
        match x {
            ConnectionState::Connected => ffi::ConnectionState::Connected,
            ConnectionState::Disconnected => ffi::ConnectionState::Disconnected,
        }
    }
}

impl From<ffi::ClassZeroConfig> for ClassZeroConfig {
    fn from(from: ffi::ClassZeroConfig) -> Self {
        ClassZeroConfig::default()
            .binary(from.binary())
            .double_bit_binary(from.double_bit_binary())
            .binary_output_status(from.binary_output_status())
            .counter(from.counter())
            .frozen_counter(from.frozen_counter())
            .analog(from.analog())
            .analog_output_status(from.analog_output_status())
            .octet_string(from.octet_string())
    }
}

impl From<&ffi::EventBufferConfig> for EventBufferConfig {
    fn from(from: &ffi::EventBufferConfig) -> Self {
        EventBufferConfig::no_events()
            .max_class_1(from.max_class_1())
            .max_class_2(from.max_class_2())
            .max_class_3(from.max_class_3())
    }
}

impl From<ffi::LinkErrorMode> for LinkErrorMode {
    fn from(from: ffi::LinkErrorMode) -> Self {
        match from {
            ffi::LinkErrorMode::Close => LinkErrorMode::Close,
            ffi::LinkErrorMode::Discard => LinkErrorMode::Discard,
        }
    }
}

impl From<ffi::LinkReadMode> for LinkReadMode {
    fn from(from: ffi::LinkReadMode) -> Self {
        match from {
            ffi::LinkReadMode::Datagram => LinkReadMode::Datagram,
            ffi::LinkReadMode::Stream => LinkReadMode::Stream,
        }
    }
}

impl From<AddrParseError> for ffi::ParamError {
    fn from(_: AddrParseError) -> Self {
        ffi::ParamError::InvalidSocketAddress
    }
}

impl From<OutstationError> for ffi::ParamError {
    fn from(_: OutstationError) -> Self {
        // a duplicate address is the only error of adding an outstation
        ffi::ParamError::OutstationDuplicateAddress
    }
}

impl From<FilterError> for ffi::ParamError {
    fn from(_: FilterError) -> Self {
        ffi::ParamError::AddressFilterConflict
    }
}

impl From<std::io::Error> for ffi::ParamError {
    fn from(error: std::io::Error) -> Self {
        tracing::error!("IO error: {}", error);
        ffi::ParamError::ServerBindError
    }
}
