// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::ffi::ParamError;
use crate::slot::Config;
use crate::transport::set;
use dnp3::app::Period;
use dnp3::link::EndpointAddress;
use dnp3::tcp::Endpoint;
use std::ffi::{CStr, CString};
use std::net::SocketAddr;
use std::time::Duration;

pub type ConnectionInfo = Config<ConnectionSettings>;

/// What a [`ConnectionInfo`] holds
#[derive(Clone)]
pub struct ConnectionSettings {
    info: dnp3::tcp::ConnectionInfo,
    /// Kept apart from `info`, which can't return to having no timeout
    timeout: Option<Period>,
}

impl ConnectionSettings {
    fn info(self) -> dnp3::tcp::ConnectionInfo {
        set(self.info, self.timeout, dnp3::tcp::ConnectionInfo::timeout)
    }
}

pub(crate) unsafe fn connection_info_create(
    endpoint: &CStr,
) -> Result<*mut ConnectionInfo, ParamError> {
    let endpoint = endpoint.to_str()?;
    // refused here, where the caller can see why, and not once the client resolves it as a name
    if endpoint.is_empty() {
        return Err(ParamError::InvalidSocketAddress);
    }
    let endpoint = Endpoint::from(endpoint.to_string());
    Ok(Config::create(ConnectionSettings {
        info: dnp3::tcp::ConnectionInfo::new(endpoint),
        timeout: None,
    }))
}

pub(crate) unsafe fn connection_info_destroy(instance: *mut ConnectionInfo) {
    Config::destroy(instance)
}

pub(crate) unsafe fn connection_info_set_timeout(instance: *mut ConnectionInfo, timeout: Duration) {
    Config::set(instance, |x| ConnectionSettings {
        timeout: crate::optional_period(timeout),
        ..x
    });
}

pub(crate) unsafe fn connection_info_set_local_endpoint(
    instance: *mut ConnectionInfo,
    local_endpoint: &CStr,
) -> Result<(), ParamError> {
    let local = local_endpoint.to_str()?.parse()?;
    Config::update(instance, |x| ConnectionSettings {
        info: x.info.local_endpoint(local),
        ..x
    })
}

pub(crate) unsafe fn connection_info_set_master_address(
    instance: *mut ConnectionInfo,
    address: u16,
) -> Result<(), ParamError> {
    let address = EndpointAddress::try_new(address)?;
    Config::update(instance, |x| ConnectionSettings {
        info: x.info.master_address(address),
        ..x
    })
}

pub struct NextEndpointAction {
    /// where to connect, or how long to wait
    action: Result<dnp3::tcp::ConnectionInfo, Duration>,
}

impl NextEndpointAction {
    /// Waits 5 seconds unless the callback chooses something else
    fn new() -> Self {
        Self {
            action: Err(Duration::from_secs(5)),
        }
    }
}

pub(crate) unsafe fn next_endpoint_action_connect_to(
    instance: *mut NextEndpointAction,
    info: *const ConnectionInfo,
) -> Result<(), ParamError> {
    let action = instance.as_mut().ok_or(ParamError::NullParameter)?;
    action.action = Ok(Config::copy(info)?.info());
    Ok(())
}

pub(crate) unsafe fn next_endpoint_action_sleep_for(
    instance: *mut NextEndpointAction,
    duration: Duration,
) -> Result<(), ParamError> {
    let action = instance.as_mut().ok_or(ParamError::NullParameter)?;

    if duration.is_zero() {
        tracing::warn!("next_endpoint_action_sleep_for called with zero duration");
    }

    action.action = Err(duration);
    Ok(())
}

pub struct ClientConnectionHandlerAdapter {
    callback: crate::ffi::ClientConnectionHandler,
    span_name: String,
}

impl ClientConnectionHandlerAdapter {
    pub(crate) fn new(callback: crate::ffi::ClientConnectionHandler, span_name: String) -> Self {
        Self {
            callback,
            span_name,
        }
    }
}

impl dnp3::tcp::ClientConnectionHandler for ClientConnectionHandlerAdapter {
    fn endpoint_span_name(&self) -> String {
        self.span_name.clone()
    }

    fn disconnected(&mut self, addr: std::net::SocketAddr, hostname: Option<&str>) -> Duration {
        use std::ffi::CString;

        let addr_str = CString::new(addr.to_string()).unwrap_or_default();
        let hostname_str = CString::new(hostname.unwrap_or("")).unwrap_or_default();

        self.callback
            .disconnected(&addr_str, &hostname_str)
            .unwrap_or_else(|| Duration::from_secs(5)) // Default to 5 seconds if callback not set
    }

    fn next(&mut self) -> Result<dnp3::tcp::ConnectionInfo, Duration> {
        let mut action = NextEndpointAction::new();
        self.callback.next(&mut action);
        action.action
    }

    fn connecting(&mut self, addr: SocketAddr, hostname: Option<&str>) {
        let addr_str = CString::new(addr.to_string()).unwrap_or_default();
        let hostname_str = CString::new(hostname.unwrap_or("")).unwrap_or_default();

        self.callback.connecting(&addr_str, &hostname_str);
    }

    fn connect_failed(&mut self, addr: SocketAddr, hostname: Option<&str>) {
        let addr_str = CString::new(addr.to_string()).unwrap_or_default();
        let hostname_str = CString::new(hostname.unwrap_or("")).unwrap_or_default();

        self.callback.connect_failed(&addr_str, &hostname_str);
    }

    fn connected(&mut self, addr: SocketAddr, hostname: Option<&str>) {
        let addr_str = CString::new(addr.to_string()).unwrap_or_default();
        let hostname_str = CString::new(hostname.unwrap_or("")).unwrap_or_default();

        self.callback.connected(&addr_str, &hostname_str);
    }

    fn resolution_failed(&mut self, host_name: &str) {
        let hostname_str = CString::new(host_name).unwrap_or_default();
        self.callback.resolution_failed(&hostname_str);
    }
}
