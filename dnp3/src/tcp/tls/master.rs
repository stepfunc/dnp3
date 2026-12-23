// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use sfio_rustls_config::ServerNameVerification;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::Arc;

use crate::phys::{PhysLayer, Socket};
use crate::tcp::tls::{HandshakeError, MinTlsVersion, TlsError};

use tokio_rustls::rustls;
use tokio_rustls::rustls::pki_types::{IpAddr, ServerName};

/// TLS configuration for a client
pub struct TlsClientConfig {
    // server name used in SNI - if and only if it's a DNS name, does nothing for IP
    server_name: ServerName<'static>,
    config: Arc<rustls::ClientConfig>,
}

impl std::fmt::Debug for TlsClientConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // the rustls configuration holds key material, so only the server name is shown
        f.debug_struct("TlsClientConfig")
            .field("server_name", &self.server_name)
            .finish_non_exhaustive()
    }
}

impl TlsClientConfig {
    /// Create a TLS client configuration that expects a full PKI with an authority, and possibly
    /// intermediate CA certificates.
    ///
    /// If `server_subject_name` is specified, then the client checks it against the SAN extension of
    /// the server's certificate. If the certificate has no SAN extension, a DNS name must match its
    /// Common Name exactly, and an IP address is rejected.
    ///
    /// If `server_subject_name` is set to None, then no server name validation is performed, and
    /// any authenticated server is allowed.
    ///
    /// * `peer_cert_path`: PEM file with the CA certificates that verify the server's chain
    /// * `local_cert_path`: PEM file with this endpoint's certificate chain
    /// * `private_key_path`: PEM file with this endpoint's private key
    /// * `password`: password of an encrypted (PKCS#8) private key, or `None` if it isn't encrypted
    /// * `min_tls_version`: the lowest TLS version to accept
    pub fn full_pki(
        server_subject_name: Option<String>,
        peer_cert_path: &Path,
        local_cert_path: &Path,
        private_key_path: &Path,
        password: Option<&str>,
        min_tls_version: MinTlsVersion,
    ) -> Result<Self, TlsError> {
        let (name_verifier, server_name) = match server_subject_name {
            None => (
                ServerNameVerification::DisableNameVerification,
                ServerName::IpAddress(IpAddr::V4(Ipv4Addr::UNSPECIFIED.into())),
            ),
            Some(x) => {
                let server_name: ServerName<'static> =
                    ServerName::try_from(x).map_err(|_| TlsError::invalid_dns_name())?;
                (ServerNameVerification::SanOrCommonName, server_name)
            }
        };

        let config = sfio_rustls_config::client::authority(
            min_tls_version.versions(),
            name_verifier,
            peer_cert_path,
            local_cert_path,
            private_key_path,
            password,
        )
        .map_err(TlsError::config)?;

        Ok(Self {
            server_name,
            config: Arc::new(config),
        })
    }

    /// Create a TLS client configuration that expects the server to present a single certificate.
    ///
    /// In lieu of performing server subject name validation, the client validates:
    ///
    /// 1) That the server presents a single certificate
    /// 2) That the certificate is a byte-for-byte match with the one loaded in `peer_cert_path`.
    /// 3) That the certificate's Validity (not before / not after) is currently valid.
    ///
    /// * `peer_cert_path`: PEM file with the server's one certificate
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
        let config = sfio_rustls_config::client::self_signed(
            min_tls_version.versions(),
            peer_cert_path,
            local_cert_path,
            private_key_path,
            password,
        )
        .map_err(TlsError::config)?;

        Ok(Self {
            //  it doesn't matter what we put here, it just needs to be an IP so that the client won't send an SNI extension
            server_name: ServerName::IpAddress(IpAddr::V4(Ipv4Addr::UNSPECIFIED.into())),
            config: Arc::new(config),
        })
    }

    pub(crate) async fn handle_connection<S: Socket>(
        &self,
        socket: S,
        endpoint: &SocketAddr,
    ) -> Result<PhysLayer, HandshakeError> {
        let stream = self
            .connect(socket)
            .await
            .inspect_err(|err| err.log(*endpoint))?;
        Ok(S::into_tls_phys(tokio_rustls::TlsStream::from(stream)))
    }

    /// Run the client side of the TLS handshake over a connected socket
    pub(super) async fn connect<S>(
        &self,
        socket: S,
    ) -> Result<tokio_rustls::client::TlsStream<S>, HandshakeError>
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    {
        let connector = tokio_rustls::TlsConnector::from(self.config.clone());
        // a server that stalls the handshake would otherwise stop the client retrying or moving on to
        // its other endpoints
        let timeout = super::handshake_timeout();
        super::handshake(timeout, || {
            connector.connect(self.server_name.clone(), socket)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tcp::tls::TLS_HANDSHAKE_TIMEOUT;
    use crate::util::test_support::tls::client_config;
    use crate::util::test_support::watchdog;
    use std::assert_matches;
    use tokio::net::TcpStream;

    #[tokio::test(start_paused = true)]
    async fn tls_handshake_with_a_server_that_never_answers_times_out() {
        watchdog(async {
            let config = client_config(MinTlsVersion::V12);

            // a server that accepts the connection and never answers the ClientHello
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = listener.local_addr().unwrap();
            let socket = TcpStream::connect(endpoint).await.unwrap();
            let _server = listener.accept().await.unwrap();

            let start = tokio::time::Instant::now();
            let result = config.handle_connection(socket, &endpoint).await;
            assert_matches!(result, Err(HandshakeError::Timeout));
            assert_eq!(start.elapsed(), TLS_HANDSHAKE_TIMEOUT);
        })
        .await;
    }
}
