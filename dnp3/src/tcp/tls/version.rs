// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use sfio_rustls_config::ProtocolVersions;

/// Minimum TLS version to allow
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MinTlsVersion {
    /// Allow TLS 1.2 and TLS 1.3
    V12,
    /// Allow only TLS 1.3
    ///
    /// A peer that does not support TLS 1.3 will fail to complete the handshake.
    V13,
}

impl MinTlsVersion {
    pub(crate) fn versions(self) -> ProtocolVersions {
        match self {
            Self::V12 => ProtocolVersions::new().enable_v12().enable_v13(),
            Self::V13 => ProtocolVersions::v13_only(),
        }
    }
}
