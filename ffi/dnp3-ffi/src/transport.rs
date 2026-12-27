// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! What channels and servers connect with. The settings classes are copied into each channel or server
//! created from them, which gets its Rust transport, with its callbacks, only then.

use std::ffi::CStr;
use std::net::SocketAddr;
use std::time::Duration;

use dnp3::app::Period;
use dnp3::link::LinkErrorMode;
use dnp3::tcp::{TcpClient, TcpServer};
use dnp3::udp::UdpEndpoint;

use crate::client_connection_handler::ClientConnectionHandlerAdapter;
use crate::ffi;
use crate::ffi::ParamError;
use crate::slot::Config;
use crate::SerialPortSettings;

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
}

impl TcpOptions {
    fn apply(self, client: TcpClient) -> TcpClient {
        let client = set(client, self.link_error_mode, TcpClient::link_error_mode);
        set(client, self.no_delay, TcpClient::no_delay)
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

/// `client`, with its connections secured by TLS
#[cfg(feature = "tls")]
pub(crate) fn with_tls(
    client: TcpClient,
    config: ffi::TlsClientConfig,
) -> Result<TcpClient, ParamError> {
    Ok(client.tls(config.try_into()?))
}

#[cfg(not(feature = "tls"))]
pub(crate) fn with_tls(
    _client: TcpClient,
    _config: ffi::TlsClientConfig,
) -> Result<TcpClient, ParamError> {
    Err(ParamError::NoSupport)
}

// the list refuses no valid string: one that isn't a socket address is a host name, which the client
// resolves when it connects
pub(crate) unsafe fn endpoint_list_create(
    main_endpoint: &CStr,
) -> Result<*mut EndpointList, ParamError> {
    Ok(Config::create(dnp3::tcp::EndpointList::new(
        main_endpoint.to_str()?,
    )))
}

pub(crate) unsafe fn endpoint_list_destroy(list: *mut EndpointList) {
    Config::destroy(list)
}

pub(crate) unsafe fn endpoint_list_add(
    list: *mut EndpointList,
    endpoint: &CStr,
) -> Result<(), ParamError> {
    let endpoint = endpoint.to_str()?;
    Config::update(list, |x| x.add_endpoint(endpoint))
}

pub(crate) unsafe fn endpoint_list_set_connect_strategy(
    list: *mut EndpointList,
    value: ffi::ConnectStrategy,
) {
    // returns nothing, so a null list is ignored, here and in the other setters without a result
    let _ = Config::update(list, |x| x.connect_strategy(value.into()));
}

pub(crate) unsafe fn endpoint_list_set_local_endpoint(
    list: *mut EndpointList,
    endpoint: &CStr,
) -> Result<(), ParamError> {
    let addr: SocketAddr = endpoint.to_str()?.parse()?;
    Config::update(list, |x| x.local_endpoint(addr))
}

pub(crate) unsafe fn endpoint_list_set_connect_timeout(list: *mut EndpointList, timeout: Duration) {
    let _ = Config::update(list, |x| x.connect_timeout(Period::saturating(timeout)));
}

pub(crate) unsafe fn tcp_client_config_create(
    endpoints: *mut EndpointList,
) -> Result<*mut TcpClientConfig, ParamError> {
    Ok(Config::create(TcpClientSettings {
        endpoints: Config::copy(endpoints)?,
        options: TcpOptions::default(),
    }))
}

pub(crate) unsafe fn tcp_client_config_destroy(instance: *mut TcpClientConfig) {
    Config::destroy(instance)
}

pub(crate) unsafe fn tcp_client_config_set_link_error_mode(
    instance: *mut TcpClientConfig,
    value: ffi::LinkErrorMode,
) {
    let _ = Config::update(instance, |mut x| {
        x.options.link_error_mode = Some(value.into());
        x
    });
}

pub(crate) unsafe fn tcp_client_config_set_no_delay(instance: *mut TcpClientConfig, value: bool) {
    let _ = Config::update(instance, |mut x| {
        x.options.no_delay = Some(value);
        x
    });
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
    Config::destroy(instance)
}

pub(crate) unsafe fn tcp_handler_config_set_link_error_mode(
    instance: *mut TcpHandlerConfig,
    value: ffi::LinkErrorMode,
) {
    let _ = Config::update(instance, |mut x| {
        x.options.link_error_mode = Some(value.into());
        x
    });
}

pub(crate) unsafe fn tcp_handler_config_set_no_delay(instance: *mut TcpHandlerConfig, value: bool) {
    let _ = Config::update(instance, |mut x| {
        x.options.no_delay = Some(value);
        x
    });
}

pub(crate) unsafe fn tcp_server_config_create(
    address: &CStr,
) -> Result<*mut TcpServerConfig, ParamError> {
    Ok(Config::create(TcpServerSettings {
        address: address.to_str()?.parse()?,
        no_delay: None,
    }))
}

pub(crate) unsafe fn tcp_server_config_destroy(instance: *mut TcpServerConfig) {
    Config::destroy(instance)
}

pub(crate) unsafe fn tcp_server_config_set_no_delay(instance: *mut TcpServerConfig, value: bool) {
    let _ = Config::update(instance, |x| TcpServerSettings {
        no_delay: Some(value),
        ..x
    });
}

pub(crate) unsafe fn serial_port_config_create(
    path: &CStr,
    settings: ffi::SerialSettings,
) -> Result<*mut SerialPortConfig, ParamError> {
    let settings = SerialPortSettings::new(path.to_str()?, settings)?;
    Ok(Config::create(settings))
}

pub(crate) unsafe fn serial_port_config_destroy(instance: *mut SerialPortConfig) {
    Config::destroy(instance)
}

pub(crate) unsafe fn serial_port_config_set_retry_strategy(
    instance: *mut SerialPortConfig,
    value: ffi::RetryStrategy,
) {
    let _ = Config::update(instance, |x| x.retry_strategy(value));
}

pub(crate) unsafe fn master_udp_config_create(
    local: &CStr,
) -> Result<*mut MasterUdpConfig, ParamError> {
    let local: SocketAddr = local.to_str()?.parse()?;
    Ok(Config::create(UdpEndpoint::new(local)))
}

pub(crate) unsafe fn master_udp_config_destroy(instance: *mut MasterUdpConfig) {
    Config::destroy(instance)
}

pub(crate) unsafe fn master_udp_config_set_read_mode(
    instance: *mut MasterUdpConfig,
    value: ffi::LinkReadMode,
) {
    let _ = Config::update(instance, |x| x.read_mode(value.into()));
}

pub(crate) unsafe fn master_udp_config_set_retry_strategy(
    instance: *mut MasterUdpConfig,
    value: ffi::RetryStrategy,
) {
    let _ = Config::update(instance, |x| x.retry(value.into()));
}
