// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

/// TLS-related errors
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct TlsError(pub(crate) TlsErrorKind);

#[derive(Debug, thiserror::Error)]
pub(crate) enum TlsErrorKind {
    #[error("invalid DNS name")]
    InvalidDnsName,
    #[error("TLS configuration error: {0}")]
    Config(sfio_rustls_config::Error),
}

impl TlsError {
    pub(crate) fn invalid_dns_name() -> Self {
        Self(TlsErrorKind::InvalidDnsName)
    }

    pub(crate) fn config(err: sfio_rustls_config::Error) -> Self {
        Self(TlsErrorKind::Config(err))
    }
}
