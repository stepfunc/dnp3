// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! What stands in for TLS configurations in a library built without TLS: they can't be created

use std::ffi::CStr;

use dnp3::tcp::{Server, TcpClient};

use crate::ffi::{self, ParamError};
use crate::slot::Config;

pub type TlsClientConfig = Config<NoTls>;
pub type TlsServerConfig = Config<NoTls>;

/// There are none, so the functions that take one are never called
#[derive(Clone)]
pub struct NoTls(!);

pub(crate) unsafe fn tls_client_config_trust_ca(
    _server_name: &CStr,
    _ca_cert_path: &CStr,
    _identity: ffi::TlsIdentityFiles,
    _min_version: ffi::MinTlsVersion,
) -> Result<*mut TlsClientConfig, ParamError> {
    Err(ParamError::NoSupport)
}

pub(crate) unsafe fn tls_client_config_trust_ca_any_name(
    _ca_cert_path: &CStr,
    _identity: ffi::TlsIdentityFiles,
    _min_version: ffi::MinTlsVersion,
) -> Result<*mut TlsClientConfig, ParamError> {
    Err(ParamError::NoSupport)
}

pub(crate) unsafe fn tls_client_config_pin_certificate(
    _server_cert_path: &CStr,
    _identity: ffi::TlsIdentityFiles,
    _min_version: ffi::MinTlsVersion,
) -> Result<*mut TlsClientConfig, ParamError> {
    Err(ParamError::NoSupport)
}

pub(crate) unsafe fn tls_client_config_destroy(instance: *mut TlsClientConfig) {
    Config::destroy(instance)
}

pub(crate) unsafe fn tls_server_config_trust_ca(
    _client_name: &CStr,
    _ca_cert_path: &CStr,
    _identity: ffi::TlsIdentityFiles,
    _min_version: ffi::MinTlsVersion,
) -> Result<*mut TlsServerConfig, ParamError> {
    Err(ParamError::NoSupport)
}

pub(crate) unsafe fn tls_server_config_trust_ca_any_name(
    _ca_cert_path: &CStr,
    _identity: ffi::TlsIdentityFiles,
    _min_version: ffi::MinTlsVersion,
) -> Result<*mut TlsServerConfig, ParamError> {
    Err(ParamError::NoSupport)
}

pub(crate) unsafe fn tls_server_config_pin_certificate(
    _client_cert_path: &CStr,
    _identity: ffi::TlsIdentityFiles,
    _min_version: ffi::MinTlsVersion,
) -> Result<*mut TlsServerConfig, ParamError> {
    Err(ParamError::NoSupport)
}

pub(crate) unsafe fn tls_server_config_destroy(instance: *mut TlsServerConfig) {
    Config::destroy(instance)
}

/// Does nothing, since there is no configuration
pub(crate) unsafe fn tls_server_config_set_max_handshakes(
    _instance: *mut TlsServerConfig,
    _max: u16,
) {
}

pub(crate) fn with_tls(_client: TcpClient, config: NoTls) -> TcpClient {
    config.0
}

pub(crate) fn set_server_tls(_server: &mut Server, config: NoTls) {
    config.0
}
