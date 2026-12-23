// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use sfio_rustls_config::ClientNameVerification;
use std::future::Future;
use std::path::Path;
use std::sync::Arc;

use tokio_rustls::rustls;

use crate::phys::{PhysLayer, Socket};
use crate::tcp::tls::{HandshakeError, MinTlsVersion, TlsError};
use tokio_rustls::rustls::pki_types::ServerName;

/// TLS configuration for a server
pub struct TlsServerConfig {
    config: Arc<rustls::ServerConfig>,
}

impl std::fmt::Debug for TlsServerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // the rustls configuration holds key material, so nothing is shown
        f.debug_struct("TlsServerConfig").finish_non_exhaustive()
    }
}

impl TlsServerConfig {
    /// Create a TLS server configuration that expects a full PKI with an authority, and possibly
    /// intermediate CA certificates.
    ///
    /// If `client_subject_name` is specified, then the server checks it against the SAN extension of
    /// the client's certificate. If the certificate has no SAN extension, a DNS name must match its
    /// Common Name exactly, and an IP address is rejected.
    ///
    /// If `client_subject_name` is set to None, then no client name validation is performed, and
    /// any authenticated client is allowed.
    ///
    /// * `peer_cert_path`: PEM file with the CA certificates that verify the client's chain
    /// * `local_cert_path`: PEM file with this endpoint's certificate chain
    /// * `private_key_path`: PEM file with this endpoint's private key
    /// * `password`: password of an encrypted (PKCS#8) private key, or `None` if it isn't encrypted
    /// * `min_tls_version`: the lowest TLS version to accept
    pub fn full_pki(
        client_subject_name: Option<String>,
        peer_cert_path: &Path,
        local_cert_path: &Path,
        private_key_path: &Path,
        password: Option<&str>,
        min_tls_version: MinTlsVersion,
    ) -> Result<Self, TlsError> {
        let name_verification = match client_subject_name {
            None => ClientNameVerification::None,
            Some(name) => {
                let name: ServerName<'static> =
                    ServerName::try_from(name).map_err(|_| TlsError::invalid_dns_name())?;
                ClientNameVerification::SanOrCommonName(name)
            }
        };

        let config = sfio_rustls_config::server::authority(
            min_tls_version.versions(),
            name_verification,
            peer_cert_path,
            local_cert_path,
            private_key_path,
            password,
        )
        .map_err(TlsError::config)?;

        Ok(Self {
            config: Arc::new(config),
        })
    }

    /// Create a TLS server configuration that expects the client to present a single certificate.
    ///
    /// In lieu of performing client subject name validation, the server validates:
    ///
    /// 1) That the client presents a single certificate
    /// 2) That the certificate is a byte-for-byte match with the one loaded in `peer_cert_path`.
    /// 3) That the certificate's Validity (not before / not after) is currently valid.
    ///
    /// * `peer_cert_path`: PEM file with the client's one certificate
    /// * `local_cert_path`: PEM file with this endpoint's one certificate
    /// * `private_key_path`: PEM file with this endpoint's private key
    /// * `password`: password of an encrypted (PKCS#8) private key, or `None` if it isn't encrypted
    /// * `min_tls_version`: the lowest TLS version to accept
    pub fn self_signed(
        peer_cert_path: &Path,
        local_cert_path: &Path,
        private_key_path: &Path,
        password: Option<&str>,
        min_tls_version: MinTlsVersion,
    ) -> Result<Self, TlsError> {
        let config = sfio_rustls_config::server::self_signed(
            min_tls_version.versions(),
            peer_cert_path,
            local_cert_path,
            private_key_path,
            password,
        )
        .map_err(TlsError::config)?;

        Ok(Self {
            config: Arc::new(config),
        })
    }

    /// Run the server's side of a TLS handshake on `socket`, in a future that owns what it needs,
    /// so that it can run in a task of its own. The handshake's timeout runs from this call, not
    /// from when the task first runs.
    pub(crate) fn handle_connection<S: Socket>(
        &self,
        socket: S,
    ) -> impl Future<Output = Result<PhysLayer, HandshakeError>> + Send + 'static {
        let acceptor = tokio_rustls::TlsAcceptor::from(self.config.clone());
        let timeout = super::handshake_timeout();
        async move {
            let stream = super::handshake(timeout, || acceptor.accept(socket)).await?;
            Ok(S::into_tls_phys(tokio_rustls::TlsStream::from(stream)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tcp::accept::test_util::PIPE;
    use crate::tcp::tls::TLS_HANDSHAKE_TIMEOUT;
    use crate::util::test_support::tls::server_config;
    use crate::util::test_support::watchdog;
    use std::assert_matches;

    #[tokio::test(start_paused = true)]
    async fn tls_handshake_that_never_starts_times_out() {
        watchdog(async {
            let config = server_config(MinTlsVersion::V12);

            // a peer that connects and never sends its ClientHello
            let (socket, _peer) = tokio::io::duplex(PIPE);

            let start = tokio::time::Instant::now();
            let result = config.handle_connection(socket).await;
            assert_matches!(result, Err(HandshakeError::Timeout));
            assert_eq!(start.elapsed(), TLS_HANDSHAKE_TIMEOUT);
        })
        .await;
    }

    // catches a timeout that starts when the handshake first runs: a server that runs it in a
    // task can poll it late, and the time until then would extend the peer's hold on its place
    #[tokio::test(start_paused = true)]
    async fn the_handshake_timeout_runs_from_when_the_handshake_is_made() {
        watchdog(async {
            let config = server_config(MinTlsVersion::V12);
            // a peer that connects and never sends its ClientHello
            let (socket, _peer) = tokio::io::duplex(PIPE);

            let start = tokio::time::Instant::now();
            let handshake = config.handle_connection(socket);
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            assert_matches!(handshake.await, Err(HandshakeError::Timeout));
            assert_eq!(start.elapsed(), TLS_HANDSHAKE_TIMEOUT);
        })
        .await;
    }
}
