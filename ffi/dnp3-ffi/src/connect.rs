// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::ffi::ParamError;
use std::net::SocketAddr;
use std::str::FromStr;

#[derive(Default)]
pub struct ConnectOptions {
    local_endpoint: Option<SocketAddr>,
    timeout: Option<std::time::Duration>,
}

impl ConnectOptions {
    /// `endpoints` with these options applied
    pub(crate) fn apply(&self, endpoints: dnp3::tcp::EndpointList) -> dnp3::tcp::EndpointList {
        let endpoints = match self.local_endpoint {
            Some(addr) => endpoints.local_endpoint(addr),
            None => endpoints,
        };
        match self.timeout {
            Some(timeout) => endpoints.connect_timeout(timeout),
            None => endpoints,
        }
    }
}

pub(crate) fn connect_options_create() -> *mut ConnectOptions {
    Box::into_raw(Box::default())
}

pub(crate) unsafe fn connect_options_destroy(instance: *mut ConnectOptions) {
    if !instance.is_null() {
        drop(Box::from_raw(instance));
    }
}

pub(crate) unsafe fn connect_options_set_timeout(
    instance: *mut ConnectOptions,
    timeout: std::time::Duration,
) {
    let options = match instance.as_mut() {
        Some(x) => x,
        None => return,
    };

    options.timeout = Some(timeout);
}

pub(crate) unsafe fn connect_options_set_local_endpoint(
    instance: *mut crate::ConnectOptions,
    endpoint: &std::ffi::CStr,
) -> Result<(), ParamError> {
    let options = match instance.as_mut() {
        Some(x) => x,
        None => return Err(ParamError::NullParameter),
    };

    let addr: SocketAddr = SocketAddr::from_str(&endpoint.to_string_lossy())
        .map_err(|_| ParamError::InvalidSocketAddress)?;

    options.local_endpoint = Some(addr);

    Ok(())
}
