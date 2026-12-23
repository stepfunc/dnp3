// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::ffi::ParamError;
use dnp3::app::Period;
use dnp3::link::EndpointAddress;
use std::ffi::{CStr, CString};
use std::net::SocketAddr;
use std::time::Duration;

pub struct ConnectionInfo {
    endpoint: Option<dnp3::tcp::Endpoint>,
    timeout: Option<Period>,
    local_endpoint: Option<SocketAddr>,
    master_address: Option<EndpointAddress>,
}

impl ConnectionInfo {
    pub(crate) fn new() -> Self {
        Self {
            endpoint: None,
            timeout: None,
            local_endpoint: None,
            master_address: None,
        }
    }

    pub(crate) fn set_endpoint(&mut self, endpoint: &str) -> Result<(), ParamError> {
        if endpoint.is_empty() {
            return Err(ParamError::InvalidSocketAddress);
        }
        self.endpoint = Some(dnp3::tcp::Endpoint::from(endpoint.to_string()));
        Ok(())
    }

    pub(crate) fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = Some(Period::saturating(timeout));
    }

    pub(crate) fn clear_timeout(&mut self) {
        self.timeout = None;
    }

    pub(crate) fn set_local_endpoint(&mut self, local: SocketAddr) {
        self.local_endpoint = Some(local);
    }

    pub(crate) fn clear_local_endpoint(&mut self) {
        self.local_endpoint = None;
    }

    pub(crate) fn set_master_address(&mut self, address: u16) -> Result<(), ParamError> {
        self.master_address = Some(EndpointAddress::try_new(address)?);
        Ok(())
    }

    pub(crate) fn build(&self) -> Result<dnp3::tcp::ConnectionInfo, ParamError> {
        let endpoint = self
            .endpoint
            .clone()
            .ok_or(ParamError::InvalidSocketAddress)?;

        let mut info = dnp3::tcp::ConnectionInfo::new(endpoint);

        if let Some(timeout) = self.timeout {
            info = info.timeout(timeout);
        }
        if let Some(local) = self.local_endpoint {
            info = info.local_endpoint(local);
        }
        if let Some(addr) = self.master_address {
            info = info.master_address(addr);
        }

        Ok(info)
    }
}

pub(crate) unsafe fn connection_info_create() -> *mut ConnectionInfo {
    Box::into_raw(Box::new(ConnectionInfo::new()))
}

pub(crate) unsafe fn connection_info_destroy(instance: *mut ConnectionInfo) {
    if !instance.is_null() {
        drop(Box::from_raw(instance));
    }
}

pub(crate) unsafe fn connection_info_set_endpoint(
    instance: *mut ConnectionInfo,
    endpoint: &CStr,
) -> Result<(), ParamError> {
    let info = instance.as_mut().ok_or(ParamError::NullParameter)?;
    info.set_endpoint(endpoint.to_str()?)
}

pub(crate) unsafe fn connection_info_set_timeout(instance: *mut ConnectionInfo, timeout: Duration) {
    if let Some(info) = instance.as_mut() {
        info.set_timeout(timeout);
    } else {
        tracing::warn!("connection_info_set_timeout called with null ConnectionInfo instance");
    }
}

pub(crate) unsafe fn connection_info_clear_timeout(instance: *mut ConnectionInfo) {
    if let Some(info) = instance.as_mut() {
        info.clear_timeout();
    } else {
        tracing::warn!("connection_info_clear_timeout called with null ConnectionInfo instance");
    }
}

pub(crate) unsafe fn connection_info_set_local_endpoint(
    instance: *mut ConnectionInfo,
    local_endpoint: &CStr,
) -> Result<(), ParamError> {
    let info = instance.as_mut().ok_or(ParamError::NullParameter)?;
    info.set_local_endpoint(local_endpoint.to_str()?.parse()?);
    Ok(())
}

pub(crate) unsafe fn connection_info_clear_local_endpoint(instance: *mut ConnectionInfo) {
    if let Some(info) = instance.as_mut() {
        info.clear_local_endpoint();
    } else {
        tracing::warn!(
            "connection_info_clear_local_endpoint called with null ConnectionInfo instance"
        );
    }
}

pub(crate) unsafe fn connection_info_set_master_address(
    instance: *mut ConnectionInfo,
    address: u16,
) -> Result<(), ParamError> {
    let info = instance.as_mut().ok_or(ParamError::NullParameter)?;
    info.set_master_address(address)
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
    let info = info.as_ref().ok_or(ParamError::NullParameter)?;
    action.action = Ok(info.build()?);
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
    pub fn new(callback: crate::ffi::ClientConnectionHandler, span_name: String) -> Self {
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
