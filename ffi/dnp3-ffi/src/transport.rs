// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The transport classes: each holds the Rust transport value until a master or outstation starts
//! on it

use std::ffi::CStr;
use std::net::SocketAddr;
use std::time::Duration;

use dnp3::app::Period;

use crate::client_connection_handler::ClientConnectionHandlerAdapter;
use crate::ffi;
use crate::ffi::ParamError;
use crate::slot::{Config, Slot};

pub type TcpClient = Slot<dnp3::tcp::TcpClient>;
pub type TcpServer = Slot<dnp3::tcp::TcpServer>;
pub type UdpEndpoint = Slot<dnp3::udp::UdpEndpoint>;
/// Copied into each client created from it
pub type EndpointList = Config<dnp3::tcp::EndpointList>;
#[cfg(feature = "serial")]
pub type SerialPort = Slot<dnp3::serial::SerialPort>;
/// Never created: the library was built without serial support
#[cfg(not(feature = "serial"))]
pub struct SerialPort(!);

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

pub(crate) unsafe fn tcp_client_create(
    endpoints: *mut EndpointList,
) -> Result<*mut TcpClient, ParamError> {
    let list = Config::copy(endpoints)?;
    Ok(Slot::create(dnp3::tcp::TcpClient::new(list)))
}

pub(crate) unsafe fn tcp_client_create_with_handler(
    handler: ffi::ClientConnectionHandler,
    span_name: &CStr,
) -> Result<*mut TcpClient, ParamError> {
    let span_name = span_name.to_str()?.to_string();
    let handler = ClientConnectionHandlerAdapter::new(handler, span_name);
    Ok(Slot::create(dnp3::tcp::TcpClient::with_handler(Box::new(
        handler,
    ))))
}

pub(crate) unsafe fn tcp_client_destroy(instance: *mut TcpClient) {
    Slot::destroy(instance)
}

pub(crate) unsafe fn tcp_client_set_link_error_mode(
    instance: *mut TcpClient,
    value: ffi::LinkErrorMode,
) -> Result<(), ParamError> {
    Slot::update(instance, |x| x.link_error_mode(value.into()))
}

pub(crate) unsafe fn tcp_client_set_no_delay(
    instance: *mut TcpClient,
    value: bool,
) -> Result<(), ParamError> {
    Slot::update(instance, |x| x.no_delay(value))
}

pub(crate) unsafe fn tcp_client_set_listener(
    instance: *mut TcpClient,
    listener: ffi::ClientStateListener,
) -> Result<(), ParamError> {
    Slot::update(instance, |x| x.listener(Box::new(listener)))
}

#[cfg(feature = "tls")]
pub(crate) unsafe fn tcp_client_set_tls(
    instance: *mut TcpClient,
    config: ffi::TlsClientConfig,
) -> Result<(), ParamError> {
    // checked first, so a client that can't take the configuration keeps its own
    Slot::get(instance)?;
    let config: dnp3::tcp::tls::TlsClientConfig = config.try_into()?;
    Slot::update(instance, |x| x.tls(config))
}

#[cfg(not(feature = "tls"))]
pub(crate) unsafe fn tcp_client_set_tls(
    instance: *mut TcpClient,
    _config: ffi::TlsClientConfig,
) -> Result<(), ParamError> {
    Slot::get(instance)?;
    Err(ParamError::NoSupport)
}

pub(crate) unsafe fn tcp_server_create(address: &CStr) -> Result<*mut TcpServer, ParamError> {
    let address: SocketAddr = address.to_str()?.parse()?;
    Ok(Slot::create(dnp3::tcp::TcpServer::new(address)))
}

pub(crate) unsafe fn tcp_server_destroy(instance: *mut TcpServer) {
    Slot::destroy(instance)
}

pub(crate) unsafe fn tcp_server_set_no_delay(
    instance: *mut TcpServer,
    value: bool,
) -> Result<(), ParamError> {
    Slot::update(instance, |x| x.no_delay(value))
}

#[cfg(feature = "serial")]
pub(crate) unsafe fn serial_port_create(
    path: &CStr,
    settings: ffi::SerialSettings,
) -> Result<*mut SerialPort, ParamError> {
    Ok(Slot::create(dnp3::serial::SerialPort::new(
        path.to_str()?,
        settings.into(),
    )))
}

#[cfg(not(feature = "serial"))]
pub(crate) unsafe fn serial_port_create(
    _path: &CStr,
    _settings: ffi::SerialSettings,
) -> Result<*mut SerialPort, ParamError> {
    Err(ParamError::NoSupport)
}

#[cfg(feature = "serial")]
pub(crate) unsafe fn serial_port_destroy(instance: *mut SerialPort) {
    Slot::destroy(instance)
}

#[cfg(not(feature = "serial"))]
pub(crate) unsafe fn serial_port_destroy(_instance: *mut SerialPort) {}

#[cfg(feature = "serial")]
pub(crate) unsafe fn serial_port_set_retry(
    instance: *mut SerialPort,
    value: ffi::RetryStrategy,
) -> Result<(), ParamError> {
    Slot::update(instance, |x| x.retry(value.into()))
}

#[cfg(not(feature = "serial"))]
pub(crate) unsafe fn serial_port_set_retry(
    _instance: *mut SerialPort,
    _value: ffi::RetryStrategy,
) -> Result<(), ParamError> {
    Err(ParamError::NoSupport)
}

#[cfg(feature = "serial")]
pub(crate) unsafe fn serial_port_set_listener(
    instance: *mut SerialPort,
    listener: ffi::PortStateListener,
) -> Result<(), ParamError> {
    Slot::update(instance, |x| x.listener(Box::new(listener)))
}

#[cfg(not(feature = "serial"))]
pub(crate) unsafe fn serial_port_set_listener(
    _instance: *mut SerialPort,
    _listener: ffi::PortStateListener,
) -> Result<(), ParamError> {
    Err(ParamError::NoSupport)
}

pub(crate) unsafe fn udp_endpoint_create(local: &CStr) -> Result<*mut UdpEndpoint, ParamError> {
    let local: SocketAddr = local.to_str()?.parse()?;
    Ok(Slot::create(dnp3::udp::UdpEndpoint::new(local)))
}

pub(crate) unsafe fn udp_endpoint_destroy(instance: *mut UdpEndpoint) {
    Slot::destroy(instance)
}

pub(crate) unsafe fn udp_endpoint_set_read_mode(
    instance: *mut UdpEndpoint,
    value: ffi::LinkReadMode,
) -> Result<(), ParamError> {
    Slot::update(instance, |x| x.read_mode(value.into()))
}

pub(crate) unsafe fn udp_endpoint_set_retry(
    instance: *mut UdpEndpoint,
    value: ffi::RetryStrategy,
) -> Result<(), ParamError> {
    Slot::update(instance, |x| x.retry(value.into()))
}
