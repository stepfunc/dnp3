// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! TLS configurations, whose factories load the files

use std::ffi::CStr;
use std::num::NonZeroUsize;
use std::path::Path;

use dnp3::ffi::TlsErrorClass;
use dnp3::tcp::tls::{TlsError, TlsIdentityFiles};
use dnp3::tcp::{Server, TcpClient};

use crate::ffi::{self, ParamError};
use crate::slot::Config;

pub type TlsClientConfig = Config<dnp3::tcp::tls::TlsClientConfig>;
pub type TlsServerConfig = Config<TlsServerSettings>;

/// What a [`TlsServerConfig`] holds, where a maximum that isn't set keeps the default of [`Server`]
#[derive(Clone)]
pub struct TlsServerSettings {
    config: dnp3::tcp::tls::TlsServerConfig,
    max_handshakes: Option<NonZeroUsize>,
}

pub(crate) unsafe fn tls_client_config_trust_ca(
    server_name: &CStr,
    ca_cert_path: &CStr,
    identity: ffi::TlsIdentityFiles,
    min_version: ffi::MinTlsVersion,
) -> Result<*mut TlsClientConfig, ParamError> {
    create(dnp3::tcp::tls::TlsClientConfig::trust_ca(
        server_name.to_str()?,
        path(ca_cert_path)?,
        &identity.try_into()?,
        min_version.into(),
    ))
}

pub(crate) unsafe fn tls_client_config_trust_ca_any_name(
    ca_cert_path: &CStr,
    identity: ffi::TlsIdentityFiles,
    min_version: ffi::MinTlsVersion,
) -> Result<*mut TlsClientConfig, ParamError> {
    create(dnp3::tcp::tls::TlsClientConfig::trust_ca_any_name(
        path(ca_cert_path)?,
        &identity.try_into()?,
        min_version.into(),
    ))
}

pub(crate) unsafe fn tls_client_config_pin_certificate(
    server_cert_path: &CStr,
    identity: ffi::TlsIdentityFiles,
    min_version: ffi::MinTlsVersion,
) -> Result<*mut TlsClientConfig, ParamError> {
    create(dnp3::tcp::tls::TlsClientConfig::pin_certificate(
        path(server_cert_path)?,
        &identity.try_into()?,
        min_version.into(),
    ))
}

pub(crate) unsafe fn tls_client_config_destroy(instance: *mut TlsClientConfig) {
    Config::destroy(instance)
}

pub(crate) unsafe fn tls_server_config_trust_ca(
    client_name: &CStr,
    ca_cert_path: &CStr,
    identity: ffi::TlsIdentityFiles,
    min_version: ffi::MinTlsVersion,
) -> Result<*mut TlsServerConfig, ParamError> {
    create_server_config(dnp3::tcp::tls::TlsServerConfig::trust_ca(
        client_name.to_str()?,
        path(ca_cert_path)?,
        &identity.try_into()?,
        min_version.into(),
    ))
}

pub(crate) unsafe fn tls_server_config_trust_ca_any_name(
    ca_cert_path: &CStr,
    identity: ffi::TlsIdentityFiles,
    min_version: ffi::MinTlsVersion,
) -> Result<*mut TlsServerConfig, ParamError> {
    create_server_config(dnp3::tcp::tls::TlsServerConfig::trust_ca_any_name(
        path(ca_cert_path)?,
        &identity.try_into()?,
        min_version.into(),
    ))
}

pub(crate) unsafe fn tls_server_config_pin_certificate(
    client_cert_path: &CStr,
    identity: ffi::TlsIdentityFiles,
    min_version: ffi::MinTlsVersion,
) -> Result<*mut TlsServerConfig, ParamError> {
    create_server_config(dnp3::tcp::tls::TlsServerConfig::pin_certificate(
        path(client_cert_path)?,
        &identity.try_into()?,
        min_version.into(),
    ))
}

pub(crate) unsafe fn tls_server_config_destroy(instance: *mut TlsServerConfig) {
    Config::destroy(instance)
}

pub(crate) unsafe fn tls_server_config_set_max_handshakes(
    instance: *mut TlsServerConfig,
    max: u16,
) {
    let max = NonZeroUsize::new(max.into()).unwrap_or(NonZeroUsize::MIN);
    // returns nothing, so a null configuration is ignored
    let _ = Config::update(instance, |x| TlsServerSettings {
        max_handshakes: Some(max),
        ..x
    });
}

/// `client`, with its connections secured by TLS
pub(crate) fn with_tls(client: TcpClient, config: dnp3::tcp::tls::TlsClientConfig) -> TcpClient {
    client.tls(config)
}

/// Secure the connections `server` accepts with TLS
pub(crate) fn set_server_tls(server: &mut Server, settings: TlsServerSettings) {
    server.tls(settings.config);
    if let Some(max) = settings.max_handshakes {
        server.max_handshakes(max);
    }
}

/// A class instance holding a configuration, or the error that its files gave
fn create_server_config(
    config: Result<dnp3::tcp::tls::TlsServerConfig, TlsError>,
) -> Result<*mut TlsServerConfig, ParamError> {
    create(config.map(|config| TlsServerSettings {
        config,
        max_handshakes: None,
    }))
}

fn create<T: Clone>(config: Result<T, TlsError>) -> Result<*mut Config<T>, ParamError> {
    let config = config.inspect_err(|err| tracing::error!("TLS error: {err}"))?;
    Ok(Config::create(config))
}

fn path(path: &CStr) -> Result<&Path, ParamError> {
    Ok(Path::new(path.to_str()?))
}

impl TryFrom<ffi::TlsIdentityFiles> for TlsIdentityFiles {
    type Error = ParamError;

    fn try_from(files: ffi::TlsIdentityFiles) -> Result<Self, Self::Error> {
        let certificate = path(files.certificate_path())?;
        let private_key = path(files.private_key_path())?;
        Ok(match files.password().to_str()? {
            "" => Self::new(certificate, private_key),
            password => Self::with_password(certificate, private_key, password),
        })
    }
}

impl From<TlsError> for ParamError {
    fn from(error: TlsError) -> Self {
        match TlsErrorClass::from(error) {
            TlsErrorClass::InvalidDnsName => Self::InvalidDnsName,
            TlsErrorClass::Other => Self::OtherTlsError,
        }
    }
}

impl From<ffi::MinTlsVersion> for dnp3::tcp::tls::MinTlsVersion {
    fn from(from: ffi::MinTlsVersion) -> Self {
        match from {
            ffi::MinTlsVersion::V12 => Self::V1_2,
            ffi::MinTlsVersion::V13 => Self::V1_3,
        }
    }
}
