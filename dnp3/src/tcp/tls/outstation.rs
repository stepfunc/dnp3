// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::Future;
use std::path::Path;
use std::sync::Arc;

use sfio_rustls_config::ClientNameVerification;
use tokio_rustls::rustls;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::rustls::server::NoServerSessionStorage;

use crate::phys::{PhysLayer, Socket};
use crate::tcp::tls::{HandshakeError, MinTlsVersion, TlsError, TlsIdentityFiles};

/// TLS configuration of a server, which says which clients it trusts
///
/// The server validates each client's certificate during the handshake, and the handshake fails if
/// it's invalid. TLS sessions aren't resumed, so this happens on every connection. One
/// configuration can be cloned for any number of servers.
#[derive(Clone)]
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
    /// Trust clients whose certificate a certificate authority (CA) issued for `client_name`
    ///
    /// Every client must present a certificate that chains to one of the certificates in
    /// `ca_cert_path`, directly or through intermediate certificates that the client presents.
    ///
    /// `client_name` is a DNS name or an IP address, which must match an entry in the SAN extension
    /// of the client's certificate. An entry for a DNS name can have a wildcard. If the certificate
    /// has no SAN extension, a DNS name must match its Common Name exactly, and an IP address is
    /// rejected. The name isn't compared with the address the client connects from.
    ///
    /// * `client_name` - Name that the certificate of every client must have
    /// * `ca_cert_path` - Path to the certificate(s) of the trusted authorities
    /// * `identity` - The server's certificate and private key
    /// * `min_tls_version` - Minimum TLS version the server accepts
    pub fn trust_ca(
        client_name: &str,
        ca_cert_path: &Path,
        identity: &TlsIdentityFiles,
        min_tls_version: MinTlsVersion,
    ) -> Result<Self, TlsError> {
        let client_name = ServerName::try_from(client_name.to_string())
            .map_err(|_| TlsError::invalid_dns_name())?;
        Self::authority(
            ClientNameVerification::SanOrCommonName(client_name),
            ca_cert_path,
            identity,
            min_tls_version,
        )
    }

    /// Trust any client whose certificate a certificate authority (CA) issued, whatever its name
    ///
    /// The client's certificate is checked as in [`trust_ca`](Self::trust_ca), except for its
    /// name. Any client with a certificate from one of the authorities is accepted.
    ///
    /// * `ca_cert_path` - Path to the certificate(s) of the trusted authorities
    /// * `identity` - The server's certificate and private key
    /// * `min_tls_version` - Minimum TLS version the server accepts
    pub fn trust_ca_any_name(
        ca_cert_path: &Path,
        identity: &TlsIdentityFiles,
        min_tls_version: MinTlsVersion,
    ) -> Result<Self, TlsError> {
        Self::authority(
            ClientNameVerification::None,
            ca_cert_path,
            identity,
            min_tls_version,
        )
    }

    /// Accept only the exact client certificate in `client_cert_path`, commonly used with
    /// self-signed certificates
    ///
    /// Every client must present this same certificate, which may be self-signed or not. The
    /// server validates:
    ///
    /// 1) That the client presents a single certificate
    /// 2) That the certificate is a byte-for-byte match with the one in `client_cert_path`
    /// 3) That the certificate's Validity (not before / not after) is currently valid
    ///
    /// It doesn't check the client's name.
    ///
    /// * `client_cert_path` - Path to the clients' certificate, the only one in the file
    /// * `identity` - The server's certificate and private key
    /// * `min_tls_version` - Minimum TLS version the server accepts
    pub fn pin_certificate(
        client_cert_path: &Path,
        identity: &TlsIdentityFiles,
        min_tls_version: MinTlsVersion,
    ) -> Result<Self, TlsError> {
        let config = sfio_rustls_config::server::self_signed(
            min_tls_version.versions(),
            client_cert_path,
            &identity.certificate_path,
            &identity.private_key_path,
            identity.password.as_deref(),
        )
        .map_err(TlsError::config)?;

        Ok(Self::new(config))
    }

    fn authority(
        name_verification: ClientNameVerification,
        ca_cert_path: &Path,
        identity: &TlsIdentityFiles,
        min_tls_version: MinTlsVersion,
    ) -> Result<Self, TlsError> {
        let config = sfio_rustls_config::server::authority(
            min_tls_version.versions(),
            name_verification,
            ca_cert_path,
            &identity.certificate_path,
            &identity.private_key_path,
            identity.password.as_deref(),
        )
        .map_err(TlsError::config)?;

        Ok(Self::new(config))
    }

    fn new(mut config: rustls::ServerConfig) -> Self {
        // a resumed session skips the check of the client's certificate, and the server would resume
        // one of any age, even after the certificate expires. Without storage it issues no sessions.
        config.session_storage = Arc::new(NoServerSessionStorage {});
        Self {
            config: Arc::new(config),
        }
    }

    /// Run the server's side of a TLS handshake on `socket`, in a future that owns what it needs,
    /// so that it can run in a task of its own. The handshake's timeout runs from this call, not
    /// from when the task first runs.
    pub(crate) fn handle_connection<S: Socket>(
        &self,
        socket: S,
    ) -> impl Future<Output = Result<PhysLayer, HandshakeError>> + use<S> {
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

    // catches a timeout that starts when the handshake first runs: a server that runs it in a
    // task can poll it late, and the time until then would extend the peer's hold on its place
    #[tokio::test(start_paused = true)]
    async fn the_handshake_timeout_runs_from_when_the_handshake_is_made() {
        watchdog(async {
            let config = server_config(MinTlsVersion::V1_2);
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
