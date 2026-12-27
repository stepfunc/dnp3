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
use dnp3::tcp::{FilterError, ServerHandle};
use dnp3::udp::{OutstationUdpConfig, UdpSocketMode};

pub use database::*;
pub use struct_constructors::*;

use crate::slot::{Config, Slot};
use crate::{ffi, with_tls, Runtime, RuntimeHandle};

mod adapters;
mod database;
mod struct_constructors;

enum OutstationServerState {
    Configuring(dnp3::tcp::Server),
    Running(ServerHandle),
    /// Binding consumed the server and failed, so it can't be used again
    BindFailed,
    /// Shut down, so it can't be used again
    Shutdown,
}

impl OutstationServerState {
    /// The builder, or the error for a call that needs a server still being configured
    fn configuring(&mut self) -> Result<&mut dnp3::tcp::Server, ffi::ParamError> {
        match self {
            Self::Configuring(server) => Ok(server),
            Self::Running(_) => Err(ffi::ParamError::ServerAlreadyStarted),
            Self::BindFailed => Err(ffi::ParamError::ServerBindError),
            Self::Shutdown => Err(ffi::ParamError::Consumed),
        }
    }

    /// Take the builder to bind it, leaving `BindFailed` until the bind succeeds
    fn take_for_bind(&mut self) -> Result<dnp3::tcp::Server, ffi::ParamError> {
        match std::mem::replace(self, Self::BindFailed) {
            Self::Configuring(server) => Ok(server),
            mut other => {
                // put the state back, with the error a call that needs a configuring server gets
                let error = other.configuring().err();
                *self = other;
                Err(error.unwrap_or(ffi::ParamError::ServerBindError))
            }
        }
    }
}

/// Calls on one server are serialized: `add_channel` and `bind` hold the lock for their whole
/// call, `shutdown` only for its state transition
pub struct OutstationServer {
    runtime: RuntimeHandle,
    state: std::sync::Mutex<OutstationServerState>,
}

impl OutstationServer {
    fn new(runtime: RuntimeHandle, server: dnp3::tcp::Server) -> Self {
        Self {
            runtime,
            state: std::sync::Mutex::new(OutstationServerState::Configuring(server)),
        }
    }

    #[expect(
        clippy::unwrap_used,
        reason = "a poisoned lock means a panic already happened while configuring the server"
    )]
    fn state(&self) -> std::sync::MutexGuard<'_, OutstationServerState> {
        self.state.lock().unwrap()
    }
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

pub(crate) unsafe fn outstation_server_create(
    runtime: *mut Runtime,
    server: *mut crate::TcpServer,
    link_error_mode: ffi::LinkErrorMode,
) -> Result<*mut OutstationServer, ffi::ParamError> {
    let runtime = crate::runtime_handle(runtime)?;
    let server = Slot::take_from(server)?;
    let server = dnp3::tcp::Server::new(server, link_error_mode.into());
    Ok(Box::into_raw(Box::new(OutstationServer::new(
        runtime.clone(),
        server,
    ))))
}

pub(crate) unsafe fn outstation_server_destroy(server: *mut OutstationServer) {
    if !server.is_null() {
        drop(Box::from_raw(server));
    }
}

pub(crate) unsafe fn outstation_server_get_local_port(server: *mut OutstationServer) -> u16 {
    match server.as_ref().map(|server| server.state()).as_deref() {
        Some(OutstationServerState::Running(handle)) => handle.local_addr().port(),
        _ => 0,
    }
}

pub(crate) unsafe fn outstation_server_shutdown(server: *mut OutstationServer) {
    if let Some(server) = server.as_ref() {
        // the lock covers only the transition, so dropping what was taken happens outside it
        let taken = std::mem::replace(&mut *server.state(), OutstationServerState::Shutdown);
        // dropping a configuring server or a running server's handle stops its channels
        drop(taken);
    }
}

#[cfg(not(feature = "tls"))]
pub(crate) unsafe fn outstation_server_set_tls(
    _server: *mut OutstationServer,
    _config: ffi::TlsServerConfig,
) -> Result<(), ffi::ParamError> {
    Err(ffi::ParamError::NoSupport)
}

#[cfg(feature = "tls")]
pub(crate) unsafe fn outstation_server_set_tls(
    server: *mut OutstationServer,
    config: ffi::TlsServerConfig,
) -> Result<(), ffi::ParamError> {
    let server = server.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    // the server's own state takes precedence over a configuration that fails to load
    server.state().configuring()?;
    // loaded with no lock held: it reads files and logs errors, and a logging callback may call
    // this server
    let config = tls_server_config(config)?;
    server.state().configuring()?.tls(config);
    Ok(())
}

#[cfg(not(feature = "tls"))]
pub(crate) unsafe fn outstation_server_set_max_handshakes(
    _server: *mut OutstationServer,
    _value: u16,
) -> Result<(), ffi::ParamError> {
    Err(ffi::ParamError::NoSupport)
}

#[cfg(feature = "tls")]
pub(crate) unsafe fn outstation_server_set_max_handshakes(
    server: *mut OutstationServer,
    value: u16,
) -> Result<(), ffi::ParamError> {
    let server = server.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    let value = std::num::NonZeroUsize::new(value.into()).unwrap_or(std::num::NonZeroUsize::MIN);
    server.state().configuring()?.max_handshakes(value);
    Ok(())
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

pub(crate) unsafe fn outstation_server_add_channel(
    server: *mut OutstationServer,
    builder: *mut crate::OutstationChannelBuilder,
    filter: *mut AddressFilter,
    listener: ffi::ConnectionStateListener,
) -> Result<*mut OutstationChannel, ffi::ParamError> {
    let server = server.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    let mut state = server.state();
    let configuring = state.configuring()?;
    let filter = filter
        .as_ref()
        .ok_or(ffi::ParamError::NullParameter)?
        .into();
    let builder = Slot::get(builder)?;
    // refused before the builder is taken, so it can be added again, and while the listener is
    // still a parameter, which drops after `state` releases the lock
    dnp3::ffi::check_filter(configuring, &filter)?;
    let ChannelBuilder { builder, channel } = builder.take()?;

    // can't fail: the filter was checked under the same lock
    let task = configuring.add_channel(builder, filter, listener)?;
    // a runtime that can't take the task drops it, and the callbacks with it, outside the lock
    drop(state);
    spawn_channel(&server.runtime, channel, task)
}

pub(crate) unsafe fn outstation_server_bind(
    server: *mut OutstationServer,
) -> Result<(), ffi::ParamError> {
    let server = server.as_ref().ok_or(ffi::ParamError::NullParameter)?;

    let mut state = server.state();
    // the server's own state takes precedence over a refusal by the runtime
    state.configuring()?;

    // The builder is taken only inside the future, so a call the runtime refuses leaves the
    // server as it was
    let (handle, task) = server.runtime.block_on(async {
        let builder = state.take_for_bind()?;
        builder.bind().await.map_err(ffi::ParamError::from)
    })??;
    server.runtime.spawn(task.run())?;

    *state = OutstationServerState::Running(handle);
    Ok(())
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
    spawn_channel(&runtime, channel, connect(builder)?)
}

/// Spawn the `task` of the channel `channel` controls
fn spawn_channel(
    runtime: &RuntimeHandle,
    channel: ChannelHandle,
    task: OutstationTask<adapters::Application>,
) -> Result<*mut OutstationChannel, ffi::ParamError> {
    runtime.spawn(task.run())?;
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
