// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

#![allow(
    clippy::missing_safety_doc,
    clippy::default_constructed_unit_structs,
    clippy::needless_lifetimes
)]
#![deny(clippy::unwrap_used, clippy::expect_used)]

pub(crate) use crate::tracing::*;
/// these use statements allow the code in the FFI to not have to known the real locations
/// but instead just use `crate::<name>` when invoking an implementation
pub use bytes::*;
pub use client_connection_handler::*;
pub use command::*;
pub use handler::*;
pub use master::*;
#[cfg(not(feature = "serial"))]
pub use no_serial::*;
#[cfg(not(feature = "tls"))]
pub use no_tls::*;
pub use outstation::*;
pub use request::*;
pub use runtime::*;
#[cfg(feature = "serial")]
pub use serial::*;
#[cfg(feature = "tls")]
pub use tls::*;
pub use transport::*;
pub use write_dead_band_request::*;

pub(crate) mod attr;

mod bytes;
mod client_connection_handler;
mod command;
mod decoding;
mod handler;
mod master;
#[cfg(not(feature = "serial"))]
mod no_serial;
#[cfg(not(feature = "tls"))]
mod no_tls;
mod outstation;
mod request;
mod runtime;
#[cfg(feature = "serial")]
mod serial;
mod slot;
#[cfg(feature = "tls")]
mod tls;
mod tracing;
mod transport;
#[rustfmt::skip]
mod variation;
mod write_dead_band_request;

#[allow(
    dead_code,
    clippy::derive_partial_eq_without_eq,
    clippy::useless_conversion,
    clippy::extra_unused_lifetimes
)]
pub mod ffi;

// The config classes: each holds its Rust value, copied into whatever it configures
pub type MasterChannelConfig = slot::Config<dnp3::master::MasterChannelConfig>;
pub type AssociationConfig = slot::Config<dnp3::master::AssociationConfig>;
pub type OpenFileRequest = slot::Config<dnp3::master::OpenFileRequest>;
pub type LinkIdConfig = slot::Config<dnp3::tcp::LinkIdConfig>;
pub type OutstationConfig = slot::Config<dnp3::outstation::OutstationConfig>;
pub type DatabaseConfig = slot::Config<dnp3::outstation::database::DatabaseConfig>;
pub type OutstationUdpConfig = slot::Config<dnp3::udp::OutstationUdpConfig>;
/// An outstation channel and its outstations, until a call creates the channel
pub type OutstationChannelBuilder = slot::Slot<outstation::ChannelBuilder>;
/// An outstation server and its channels, until a call starts the server
pub type OutstationServerBuilder = slot::Slot<outstation::ServerBuilder>;

/// The handle of `runtime`, or the error of a null or shut-down runtime
pub(crate) unsafe fn runtime_handle(
    runtime: *mut Runtime,
) -> Result<RuntimeHandle, ffi::ParamError> {
    Ok(unsafe { runtime.as_ref() }
        .ok_or(ffi::ParamError::NullParameter)?
        .handle()?)
}

static VERSION: std::sync::LazyLock<std::ffi::CString> = std::sync::LazyLock::new(version_c_string);

#[expect(clippy::expect_used, reason = "the crate version is a constant")]
fn version_c_string() -> std::ffi::CString {
    std::ffi::CString::new(dnp3::VERSION).expect("version contains no NUL")
}

fn version() -> &'static std::ffi::CStr {
    &VERSION
}

impl From<crate::TracingInitError> for std::os::raw::c_int {
    fn from(_: crate::TracingInitError) -> Self {
        crate::ffi::ParamError::LoggingAlreadyConfigured.into()
    }
}

impl From<crate::runtime::RuntimeError> for std::os::raw::c_int {
    fn from(err: crate::runtime::RuntimeError) -> Self {
        let err: crate::ffi::ParamError = err.into();
        err.into()
    }
}

impl From<dnp3::app::Shutdown> for crate::ffi::ParamError {
    fn from(_: dnp3::app::Shutdown) -> Self {
        crate::ffi::ParamError::Shutdown
    }
}

impl From<dnp3::ffi::requests::Refused> for crate::ffi::ParamError {
    fn from(refused: dnp3::ffi::requests::Refused) -> Self {
        match refused {
            dnp3::ffi::requests::Refused::QueueFull => crate::ffi::ParamError::TooManyRequests,
            dnp3::ffi::requests::Refused::Shutdown => crate::ffi::ParamError::Shutdown,
        }
    }
}

impl From<RuntimeError> for crate::ffi::ParamError {
    fn from(err: crate::runtime::RuntimeError) -> Self {
        match err {
            crate::runtime::RuntimeError::RuntimeDestroyed => {
                crate::ffi::ParamError::RuntimeDestroyed
            }
            crate::runtime::RuntimeError::CannotBlockWithinAsync => {
                crate::ffi::ParamError::RuntimeCannotBlockWithinAsync
            }
            crate::runtime::RuntimeError::FailedToCreateRuntime => {
                crate::ffi::ParamError::RuntimeCreationFailure
            }
        }
    }
}

/// The bindings have no optional duration, so zero turns off a setting that is optional in Rust
fn optional_period(value: std::time::Duration) -> Option<dnp3::app::Period> {
    (!value.is_zero()).then(|| dnp3::app::Period::saturating(value))
}
