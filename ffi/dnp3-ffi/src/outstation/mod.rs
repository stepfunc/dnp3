// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::ffi::CStr;
use std::net::AddrParseError;
use std::time::Duration;

use dnp3::app::{BufferSize, BufferSizeError, Listener, MaybeAsync, Period, Timeout};
use dnp3::link::{EndpointAddress, LinkErrorMode, LinkReadMode};
use dnp3::outstation::database::{ClassZeroConfig, DatabaseConfig, EventBufferConfig};
use dnp3::outstation::{
    ConnectionState, OutstationBuilder, OutstationConfig, OutstationHandle, OutstationTask,
};
#[cfg(feature = "enable-tls")]
use dnp3::tcp::tls::TlsServerConfig;
use dnp3::tcp::{FilterError, ServerHandle};
use dnp3::udp::{OutstationUdpConfig, UdpSocketMode};

pub use database::*;
pub use struct_constructors::*;

use crate::slot::{Config, Slot};
use crate::{ffi, Runtime, RuntimeHandle};

mod adapters;
mod database;
mod struct_constructors;

enum OutstationServerState {
    Configuring(dnp3::tcp::Server),
    #[allow(dead_code)]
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

/// Calls on one server are serialized: `add_outstation` and `bind` hold the lock for their whole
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

pub struct Outstation {
    handle: OutstationHandle,
    runtime: RuntimeHandle,
}

pub unsafe fn outstation_server_create(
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

pub unsafe fn outstation_server_destroy(server: *mut OutstationServer) {
    if !server.is_null() {
        drop(Box::from_raw(server));
    }
}

pub unsafe fn outstation_server_shutdown(server: *mut OutstationServer) {
    if let Some(server) = server.as_ref() {
        // the lock covers only the transition, so dropping what was taken happens outside it
        let taken = std::mem::replace(&mut *server.state(), OutstationServerState::Shutdown);
        // dropping a configuring server or a running server's handle stops its outstations
        drop(taken);
    }
}

#[cfg(not(feature = "enable-tls"))]
pub unsafe fn outstation_server_set_tls(
    _server: *mut OutstationServer,
    _config: ffi::TlsServerConfig,
) -> Result<(), ffi::ParamError> {
    Err(ffi::ParamError::NoSupport)
}

#[cfg(feature = "enable-tls")]
pub unsafe fn outstation_server_set_tls(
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

#[cfg(feature = "enable-tls")]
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

pub unsafe fn outstation_server_start_outstation(
    server: *mut OutstationServer,
    builder: *mut crate::OutstationBuilder,
    filter: *mut AddressFilter,
    listener: ffi::ConnectionStateListener,
    application: ffi::OutstationApplication,
    information: ffi::OutstationInformation,
    control_handler: ffi::ControlHandler,
) -> Result<*mut Outstation, ffi::ParamError> {
    let server = server.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    let mut state = server.state();
    let configuring = state.configuring()?;
    let filter = filter
        .as_ref()
        .ok_or(ffi::ParamError::NullParameter)?
        .into();
    let builder = Slot::take_from(builder)?;

    let (handle, task) = configuring.add_outstation(builder, filter, Box::new(listener))?;
    spawn_outstation(
        &server.runtime,
        handle,
        task,
        application,
        information,
        control_handler,
    )
}

pub unsafe fn outstation_server_bind(server: *mut OutstationServer) -> Result<(), ffi::ParamError> {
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

pub unsafe fn outstation_destroy(outstation: *mut Outstation) {
    if !outstation.is_null() {
        drop(Box::from_raw(outstation));
    }
}

pub unsafe fn outstation_shutdown(outstation: *mut Outstation) {
    if let Some(outstation) = outstation.as_ref() {
        outstation.handle.shutdown();
    }
}

pub(crate) unsafe fn outstation_transaction(
    outstation: *mut Outstation,
    callback: ffi::DatabaseTransaction,
) {
    if let Some(outstation) = outstation.as_ref() {
        outstation.handle.transaction(|database| {
            callback.execute(database as *mut _);
        });
    }
}

pub unsafe fn outstation_set_decode_level(
    outstation: *mut Outstation,
    level: ffi::DecodeLevel,
) -> Result<(), ffi::ParamError> {
    let outstation = outstation.as_ref().ok_or(ffi::ParamError::NullParameter)?;
    outstation
        .runtime
        .block_on(outstation.handle.set_decode_level(level.into()))??;
    Ok(())
}

pub unsafe fn outstation_enable(outstation: *mut crate::Outstation) {
    if let Some(outstation) = outstation.as_ref() {
        outstation.handle.enable();
    }
}

pub unsafe fn outstation_disable(outstation: *mut crate::Outstation) {
    if let Some(outstation) = outstation.as_ref() {
        outstation.handle.disable();
    }
}

fn spawn_outstation(
    runtime: &RuntimeHandle,
    handle: OutstationHandle,
    task: OutstationTask,
    application: ffi::OutstationApplication,
    information: ffi::OutstationInformation,
    control_handler: ffi::ControlHandler,
) -> Result<*mut Outstation, ffi::ParamError> {
    let application = adapters::Application::new(
        application,
        information,
        control_handler,
        handle.get_database_handle(),
    );
    runtime.spawn(task.run(application))?;
    Ok(Box::into_raw(Box::new(Outstation {
        handle,
        runtime: runtime.clone(),
    })))
}

pub(crate) unsafe fn outstation_builder_create(
    config: *mut crate::OutstationConfig,
    database: *mut crate::DatabaseConfig,
) -> Result<*mut crate::OutstationBuilder, ffi::ParamError> {
    let config = Config::copy(config)?;
    let database = Config::copy(database)?;
    Ok(Slot::create(OutstationBuilder::new(config, database)))
}

pub(crate) unsafe fn outstation_builder_destroy(instance: *mut crate::OutstationBuilder) {
    Slot::destroy(instance)
}

pub(crate) unsafe fn outstation_builder_set_decode_level(
    instance: *mut crate::OutstationBuilder,
    value: ffi::DecodeLevel,
) -> Result<(), ffi::ParamError> {
    let value = value.into();
    Slot::update(instance, |x| x.decode_level(value))
}

pub(crate) unsafe fn outstation_builder_set_write_timeout(
    instance: *mut crate::OutstationBuilder,
    value: Duration,
) -> Result<(), ffi::ParamError> {
    let timeout = Timeout::from_duration(value)?;
    Slot::update(instance, |x| x.write_timeout(timeout))
}

pub(crate) unsafe fn outstation_builder_database(
    instance: *mut crate::OutstationBuilder,
    callback: ffi::DatabaseTransaction,
) -> Result<(), ffi::ParamError> {
    Slot::update(instance, |x| {
        x.database(|database| callback.execute(database as *mut _))
    })
}

/// The runtime, the builder and the transport, each checked before any is taken, so a call that
/// fails consumes nothing
unsafe fn start_parts<T>(
    runtime: *mut Runtime,
    builder: *mut crate::OutstationBuilder,
    transport: *mut Slot<T>,
) -> Result<(RuntimeHandle, OutstationBuilder, T), ffi::ParamError> {
    let runtime = crate::runtime_handle(runtime)?;
    let builder = Slot::get(builder)?;
    let transport = Slot::get(transport)?;
    Ok((runtime, builder.take()?, transport.take()?))
}

pub(crate) unsafe fn outstation_builder_start_tcp_client(
    instance: *mut crate::OutstationBuilder,
    runtime: *mut Runtime,
    client: *mut crate::TcpClient,
    application: ffi::OutstationApplication,
    information: ffi::OutstationInformation,
    control_handler: ffi::ControlHandler,
) -> Result<*mut Outstation, ffi::ParamError> {
    let (runtime, builder, client) = start_parts(runtime, instance, client)?;
    let (handle, task) = builder.tcp_client(client);
    spawn_outstation(
        &runtime,
        handle,
        task,
        application,
        information,
        control_handler,
    )
}

#[cfg(feature = "serial")]
pub(crate) unsafe fn outstation_builder_start_serial(
    instance: *mut crate::OutstationBuilder,
    runtime: *mut Runtime,
    port: *mut crate::SerialPort,
    application: ffi::OutstationApplication,
    information: ffi::OutstationInformation,
    control_handler: ffi::ControlHandler,
) -> Result<*mut Outstation, ffi::ParamError> {
    let (runtime, builder, port) = start_parts(runtime, instance, port)?;
    let (handle, task) = builder.serial(port);
    spawn_outstation(
        &runtime,
        handle,
        task,
        application,
        information,
        control_handler,
    )
}

#[cfg(not(feature = "serial"))]
pub(crate) unsafe fn outstation_builder_start_serial(
    _instance: *mut crate::OutstationBuilder,
    _runtime: *mut Runtime,
    _port: *mut crate::SerialPort,
    _application: ffi::OutstationApplication,
    _information: ffi::OutstationInformation,
    _control_handler: ffi::ControlHandler,
) -> Result<*mut Outstation, ffi::ParamError> {
    Err(ffi::ParamError::NoSupport)
}

pub(crate) unsafe fn outstation_builder_start_udp(
    instance: *mut crate::OutstationBuilder,
    runtime: *mut Runtime,
    config: *mut crate::OutstationUdpConfig,
    application: ffi::OutstationApplication,
    information: ffi::OutstationInformation,
    control_handler: ffi::ControlHandler,
) -> Result<*mut Outstation, ffi::ParamError> {
    let (runtime, builder, config) = start_parts(runtime, instance, config)?;
    let (handle, task) = builder.udp(config);
    spawn_outstation(
        &runtime,
        handle,
        task,
        application,
        information,
        control_handler,
    )
}

pub(crate) unsafe fn outstation_udp_config_create(
    local: &CStr,
    remote: &CStr,
) -> Result<*mut crate::OutstationUdpConfig, ffi::ParamError> {
    let local = local.to_str()?.parse()?;
    let remote = remote.to_str()?.parse()?;
    Ok(Slot::create(OutstationUdpConfig::new(local, remote)))
}

pub(crate) unsafe fn outstation_udp_config_destroy(instance: *mut crate::OutstationUdpConfig) {
    Slot::destroy(instance)
}

pub(crate) unsafe fn outstation_udp_config_set_socket_mode(
    instance: *mut crate::OutstationUdpConfig,
    value: ffi::UdpSocketMode,
) -> Result<(), ffi::ParamError> {
    Slot::update(instance, |x| x.socket_mode(value.into()))
}

pub(crate) unsafe fn outstation_udp_config_set_read_mode(
    instance: *mut crate::OutstationUdpConfig,
    value: ffi::LinkReadMode,
) -> Result<(), ffi::ParamError> {
    Slot::update(instance, |x| x.read_mode(value.into()))
}

pub(crate) unsafe fn outstation_udp_config_set_retry(
    instance: *mut crate::OutstationUdpConfig,
    value: ffi::RetryStrategy,
) -> Result<(), ffi::ParamError> {
    Slot::update(instance, |x| x.retry(value.into()))
}

pub(crate) unsafe fn outstation_config_create(
    outstation_address: u16,
    master_address: u16,
) -> Result<*mut crate::OutstationConfig, ffi::ParamError> {
    let outstation = EndpointAddress::try_new(outstation_address)?;
    let master = EndpointAddress::try_new(master_address)?;
    Ok(Config::create(OutstationConfig::new(outstation, master)))
}

pub(crate) unsafe fn outstation_config_destroy(instance: *mut crate::OutstationConfig) {
    Config::destroy(instance)
}

pub(crate) unsafe fn outstation_config_set_solicited_buffer_size(
    instance: *mut crate::OutstationConfig,
    value: u16,
) -> Result<(), ffi::ParamError> {
    let size = BufferSize::new(value.into())?;
    Config::update(instance, |x| x.solicited_buffer_size(size))
}

pub(crate) unsafe fn outstation_config_set_unsolicited_buffer_size(
    instance: *mut crate::OutstationConfig,
    value: u16,
) -> Result<(), ffi::ParamError> {
    let size = BufferSize::new(value.into())?;
    Config::update(instance, |x| x.unsolicited_buffer_size(size))
}

pub(crate) unsafe fn outstation_config_set_rx_buffer_size(
    instance: *mut crate::OutstationConfig,
    value: u16,
) -> Result<(), ffi::ParamError> {
    let size = BufferSize::new(value.into())?;
    Config::update(instance, |x| x.rx_buffer_size(size))
}

pub(crate) unsafe fn outstation_config_set_confirm_timeout(
    instance: *mut crate::OutstationConfig,
    value: Duration,
) -> Result<(), ffi::ParamError> {
    let timeout = Timeout::from_duration(value)?;
    Config::update(instance, |x| x.confirm_timeout(timeout))
}

pub(crate) unsafe fn outstation_config_set_select_timeout(
    instance: *mut crate::OutstationConfig,
    value: Duration,
) -> Result<(), ffi::ParamError> {
    let timeout = Timeout::from_duration(value)?;
    Config::update(instance, |x| x.select_timeout(timeout))
}

pub(crate) unsafe fn outstation_config_set_self_address(
    instance: *mut crate::OutstationConfig,
    value: bool,
) -> Result<(), ffi::ParamError> {
    Config::update(instance, |x| x.self_address(value))
}

pub(crate) unsafe fn outstation_config_set_broadcast(
    instance: *mut crate::OutstationConfig,
    value: bool,
) -> Result<(), ffi::ParamError> {
    Config::update(instance, |x| x.broadcast(value))
}

pub(crate) unsafe fn outstation_config_set_unsolicited(
    instance: *mut crate::OutstationConfig,
    value: bool,
) -> Result<(), ffi::ParamError> {
    Config::update(instance, |x| x.unsolicited(value))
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

pub(crate) unsafe fn outstation_config_set_keep_alive(
    instance: *mut crate::OutstationConfig,
    value: Duration,
) -> Result<(), ffi::ParamError> {
    Config::update(instance, |x| x.keep_alive(crate::keep_alive(value)))
}

pub(crate) unsafe fn outstation_config_set_max_controls_per_request(
    instance: *mut crate::OutstationConfig,
    value: u16,
) -> Result<(), ffi::ParamError> {
    // the maximum means no limit, as it did when this was a struct field
    let value = (value != u16::MAX).then_some(value);
    Config::update(instance, |x| x.max_controls_per_request(value))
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
    fn update(&mut self, value: ConnectionState) -> MaybeAsync<()> {
        self.on_change(value.into());
        MaybeAsync::ready(())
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
            .max_binary(from.max_binary())
            .max_double_binary(from.max_double_bit_binary())
            .max_binary_output_status(from.max_binary_output_status())
            .max_counter(from.max_counter())
            .max_frozen_counter(from.max_frozen_counter())
            .max_analog(from.max_analog())
            .max_analog_output_status(from.max_analog_output_status())
            .max_octet_string(from.max_octet_string())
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

impl From<BufferSizeError> for ffi::ParamError {
    fn from(_: BufferSizeError) -> Self {
        ffi::ParamError::InvalidBufferSize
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
