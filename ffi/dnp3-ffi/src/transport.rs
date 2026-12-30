// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! What channels and servers connect with. The settings classes are copied into each channel or server
//! created from them, which gets its Rust transport, with its callbacks, only then.

use std::ffi::CStr;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use dnp3::link::LinkErrorMode;
use dnp3::tcp::{ChannelLoggingMode, Endpoint, InvalidEndpoint, TcpClient, TcpServer};
use dnp3::udp::UdpEndpoint;

use crate::SerialPortSettings;
use crate::client_connection_handler::ClientConnectionHandlerAdapter;
use crate::ffi;
use crate::ffi::ParamError;
use crate::slot::Config;

pub type EndpointList = Config<dnp3::tcp::EndpointList>;
pub type TcpClientConfig = Config<TcpClientSettings>;
pub type TcpHandlerConfig = Config<TcpHandlerSettings>;
pub type TcpServerConfig = Config<TcpServerSettings>;
pub type SerialPortConfig = Config<SerialPortSettings>;
pub type MasterUdpConfig = Config<UdpEndpoint>;

/// What a [`TcpClientConfig`] holds
#[derive(Clone)]
pub struct TcpClientSettings {
    endpoints: dnp3::tcp::EndpointList,
    options: TcpOptions,
}

impl TcpClientSettings {
    pub(crate) fn client(self, listener: ffi::ClientStateListener) -> TcpClient {
        self.options
            .apply(TcpClient::new(self.endpoints))
            .listener(listener)
    }
}

/// What a [`TcpHandlerConfig`] holds
#[derive(Clone)]
pub struct TcpHandlerSettings {
    span_name: String,
    options: TcpOptions,
}

impl TcpHandlerSettings {
    pub(crate) fn client(
        self,
        handler: ffi::ClientConnectionHandler,
        listener: ffi::ClientStateListener,
    ) -> TcpClient {
        let handler = ClientConnectionHandlerAdapter::new(handler, self.span_name);
        self.options
            .apply(TcpClient::with_handler(Box::new(handler)))
            .listener(listener)
    }
}

/// How a client treats its connections, where an option that isn't set keeps the default of
/// [`TcpClient`]
#[derive(Copy, Clone, Default)]
struct TcpOptions {
    link_error_mode: Option<LinkErrorMode>,
    no_delay: Option<bool>,
    channel_logging: Option<ChannelLoggingMode>,
}

impl TcpOptions {
    fn apply(self, client: TcpClient) -> TcpClient {
        let client = set(client, self.link_error_mode, TcpClient::link_error_mode);
        let client = set(client, self.no_delay, TcpClient::no_delay);
        set(client, self.channel_logging, TcpClient::channel_logging)
    }
}

/// What a [`TcpServerConfig`] holds, where an option that isn't set keeps the default of [`TcpServer`]
#[derive(Copy, Clone)]
pub struct TcpServerSettings {
    address: SocketAddr,
    no_delay: Option<bool>,
}

impl TcpServerSettings {
    pub(crate) fn server(self) -> TcpServer {
        set(
            TcpServer::new(self.address),
            self.no_delay,
            TcpServer::no_delay,
        )
    }
}

/// Set an option of a client or server with `setter`, if the application set it
fn set<B, T, F: FnOnce(B, T) -> B>(builder: B, value: Option<T>, setter: F) -> B {
    match value {
        Some(value) => setter(builder, value),
        None => builder,
    }
}

/// The socket address of an IP address and a port
pub(crate) fn socket_addr(address: &CStr, port: u16) -> Result<SocketAddr, ParamError> {
    let address = address.to_str()?;
    match address.parse::<IpAddr>() {
        Ok(ip) => Ok(SocketAddr::new(ip, port)),
        // the scope of an IPv6 address, as in fe80::1%3, parses only as part of a socket address
        Err(_) => Ok(format!("[{address}]:{port}").parse()?),
    }
}

impl From<ffi::ChannelLoggingMode> for ChannelLoggingMode {
    fn from(from: ffi::ChannelLoggingMode) -> Self {
        match from {
            ffi::ChannelLoggingMode::Verbose => ChannelLoggingMode::Verbose,
            ffi::ChannelLoggingMode::StateChanges => ChannelLoggingMode::StateChanges,
        }
    }
}

impl From<InvalidEndpoint> for ParamError {
    fn from(_: InvalidEndpoint) -> Self {
        ParamError::InvalidHost
    }
}

pub(crate) unsafe fn endpoint_list_create(
    host: &CStr,
    port: u16,
) -> Result<*mut EndpointList, ParamError> {
    let endpoint = Endpoint::new(host.to_str()?, port)?;
    Ok(Config::create(dnp3::tcp::EndpointList::new(endpoint)))
}

pub(crate) unsafe fn endpoint_list_destroy(list: *mut EndpointList) {
    unsafe { Config::destroy(list) }
}

pub(crate) unsafe fn endpoint_list_add(
    list: *mut EndpointList,
    host: &CStr,
    port: u16,
) -> Result<(), ParamError> {
    let endpoint = Endpoint::new(host.to_str()?, port)?;
    unsafe { Config::update(list, |x| x.add_endpoint(endpoint)) }
}

pub(crate) unsafe fn endpoint_list_set_connect_strategy(
    list: *mut EndpointList,
    value: ffi::ConnectStrategy,
) {
    unsafe { Config::set(list, |x| x.connect_strategy(value.into())) };
}

pub(crate) unsafe fn endpoint_list_set_local_endpoint(
    list: *mut EndpointList,
    address: &CStr,
    port: u16,
) -> Result<(), ParamError> {
    let addr = socket_addr(address, port)?;
    unsafe { Config::update(list, |x| x.local_endpoint(addr)) }
}

pub(crate) unsafe fn endpoint_list_set_connect_timeout(list: *mut EndpointList, timeout: Duration) {
    let timeout = crate::optional_period(timeout);
    unsafe { Config::set(list, |x| dnp3::ffi::set_connect_timeout(x, timeout)) };
}

pub(crate) unsafe fn tcp_client_config_create(
    endpoints: *mut EndpointList,
) -> Result<*mut TcpClientConfig, ParamError> {
    Ok(Config::create(TcpClientSettings {
        endpoints: unsafe { Config::copy(endpoints) }?,
        options: TcpOptions::default(),
    }))
}

pub(crate) unsafe fn tcp_client_config_destroy(instance: *mut TcpClientConfig) {
    unsafe { Config::destroy(instance) }
}

pub(crate) unsafe fn tcp_client_config_set_link_error_mode(
    instance: *mut TcpClientConfig,
    value: ffi::LinkErrorMode,
) {
    unsafe {
        Config::set(instance, |mut x| {
            x.options.link_error_mode = Some(value.into());
            x
        })
    };
}

pub(crate) unsafe fn tcp_client_config_set_no_delay(instance: *mut TcpClientConfig, value: bool) {
    unsafe {
        Config::set(instance, |mut x| {
            x.options.no_delay = Some(value);
            x
        })
    };
}

pub(crate) unsafe fn tcp_client_config_set_channel_logging(
    instance: *mut TcpClientConfig,
    value: ffi::ChannelLoggingMode,
) {
    unsafe {
        Config::set(instance, |mut x| {
            x.options.channel_logging = Some(value.into());
            x
        })
    };
}

pub(crate) unsafe fn tcp_handler_config_create(
    name: &CStr,
) -> Result<*mut TcpHandlerConfig, ParamError> {
    Ok(Config::create(TcpHandlerSettings {
        span_name: name.to_str()?.to_string(),
        options: TcpOptions::default(),
    }))
}

pub(crate) unsafe fn tcp_handler_config_destroy(instance: *mut TcpHandlerConfig) {
    unsafe { Config::destroy(instance) }
}

pub(crate) unsafe fn tcp_handler_config_set_link_error_mode(
    instance: *mut TcpHandlerConfig,
    value: ffi::LinkErrorMode,
) {
    unsafe {
        Config::set(instance, |mut x| {
            x.options.link_error_mode = Some(value.into());
            x
        })
    };
}

pub(crate) unsafe fn tcp_handler_config_set_no_delay(instance: *mut TcpHandlerConfig, value: bool) {
    unsafe {
        Config::set(instance, |mut x| {
            x.options.no_delay = Some(value);
            x
        })
    };
}

pub(crate) unsafe fn tcp_handler_config_set_channel_logging(
    instance: *mut TcpHandlerConfig,
    value: ffi::ChannelLoggingMode,
) {
    unsafe {
        Config::set(instance, |mut x| {
            x.options.channel_logging = Some(value.into());
            x
        })
    };
}

pub(crate) unsafe fn tcp_server_config_create(
    address: &CStr,
    port: u16,
) -> Result<*mut TcpServerConfig, ParamError> {
    Ok(Config::create(TcpServerSettings {
        address: socket_addr(address, port)?,
        no_delay: None,
    }))
}

pub(crate) unsafe fn tcp_server_config_destroy(instance: *mut TcpServerConfig) {
    unsafe { Config::destroy(instance) }
}

pub(crate) unsafe fn tcp_server_config_set_no_delay(instance: *mut TcpServerConfig, value: bool) {
    unsafe {
        Config::set(instance, |x| TcpServerSettings {
            no_delay: Some(value),
            ..x
        })
    };
}

// the factories are in `tls.rs`, or `no_tls.rs` in a library built without TLS
pub(crate) unsafe fn tls_client_config_destroy(instance: *mut crate::TlsClientConfig) {
    unsafe { Config::destroy(instance) }
}

pub(crate) unsafe fn tls_server_config_destroy(instance: *mut crate::TlsServerConfig) {
    unsafe { Config::destroy(instance) }
}

pub(crate) unsafe fn serial_port_config_create(
    path: &CStr,
    settings: ffi::SerialSettings,
) -> Result<*mut SerialPortConfig, ParamError> {
    let settings = SerialPortSettings::new(path.to_str()?, settings)?;
    Ok(Config::create(settings))
}

pub(crate) unsafe fn serial_port_config_destroy(instance: *mut SerialPortConfig) {
    unsafe { Config::destroy(instance) }
}

pub(crate) unsafe fn serial_port_config_set_retry_strategy(
    instance: *mut SerialPortConfig,
    value: ffi::RetryStrategy,
) {
    unsafe { Config::set(instance, |x| x.retry_strategy(value)) };
}

pub(crate) unsafe fn master_udp_config_create(
    local_address: &CStr,
    local_port: u16,
) -> Result<*mut MasterUdpConfig, ParamError> {
    let local = socket_addr(local_address, local_port)?;
    Ok(Config::create(UdpEndpoint::new(local)))
}

pub(crate) unsafe fn master_udp_config_destroy(instance: *mut MasterUdpConfig) {
    unsafe { Config::destroy(instance) }
}

pub(crate) unsafe fn master_udp_config_set_read_mode(
    instance: *mut MasterUdpConfig,
    value: ffi::LinkReadMode,
) {
    unsafe { Config::set(instance, |x| x.read_mode(value.into())) };
}

pub(crate) unsafe fn master_udp_config_set_retry_strategy(
    instance: *mut MasterUdpConfig,
    value: ffi::RetryStrategy,
) {
    unsafe { Config::set(instance, |x| x.retry(value.into())) };
}
