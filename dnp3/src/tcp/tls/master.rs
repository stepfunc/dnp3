// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::Arc;

use sfio_rustls_config::ServerNameVerification;
use tokio_rustls::rustls;
use tokio_rustls::rustls::client::Resumption;
use tokio_rustls::rustls::pki_types::ServerName;

use crate::phys::{PhysLayer, Socket};
use crate::tcp::tls::{HandshakeError, MinTlsVersion, TlsError, TlsIdentityFiles};

/// TLS configuration of a client, which says which servers it trusts
///
/// The client validates the server's certificate during the handshake, and the handshake fails if
/// it's invalid. TLS sessions aren't resumed, so this happens on every connection. One
/// configuration can be cloned for any number of clients.
#[derive(Clone)]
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
    /// Trust servers whose certificate a certificate authority (CA) issued for `server_name`
    ///
    /// The server's certificate must chain to one of the certificates in `ca_cert_path`, directly
    /// or through intermediate certificates that the server presents.
    ///
    /// `server_name` is a DNS name or an IP address, which must match an entry in the SAN extension
    /// of the server's certificate. An entry for a DNS name can have a wildcard. If the certificate
    /// has no SAN extension, a DNS name must match its Common Name exactly, and an IP address is
    /// rejected.
    ///
    /// * `server_name` - Name of the server
    /// * `ca_cert_path` - Path to the certificate(s) of the trusted authorities
    /// * `identity` - The client's certificate and private key
    /// * `min_tls_version` - Minimum TLS version the client accepts
    pub fn trust_ca(
        server_name: &str,
        ca_cert_path: &Path,
        identity: &TlsIdentityFiles,
        min_tls_version: MinTlsVersion,
    ) -> Result<Self, TlsError> {
        let server_name = ServerName::try_from(server_name.to_string())
            .map_err(|_| TlsError::invalid_dns_name())?;
        Self::authority(Some(server_name), ca_cert_path, identity, min_tls_version)
    }

    /// Trust any server whose certificate a certificate authority (CA) issued, whatever its name
    ///
    /// The server's certificate is checked as in [`trust_ca`](Self::trust_ca), except for its
    /// name. Any server with a certificate from one of the authorities is accepted, so a client of
    /// several servers is better off with one configuration for each name.
    ///
    /// * `ca_cert_path` - Path to the certificate(s) of the trusted authorities
    /// * `identity` - The client's certificate and private key
    /// * `min_tls_version` - Minimum TLS version the client accepts
    pub fn trust_ca_any_name(
        ca_cert_path: &Path,
        identity: &TlsIdentityFiles,
        min_tls_version: MinTlsVersion,
    ) -> Result<Self, TlsError> {
        Self::authority(None, ca_cert_path, identity, min_tls_version)
    }

    /// Accept only the exact server certificate in `server_cert_path`, commonly used with
    /// self-signed certificates
    ///
    /// The certificate may be self-signed or not. The client validates:
    ///
    /// 1) That the server presents a single certificate
    /// 2) That the certificate is a byte-for-byte match with the one in `server_cert_path`
    /// 3) That the certificate's Validity (not before / not after) is currently valid
    ///
    /// It doesn't check the server's name.
    ///
    /// * `server_cert_path` - Path to the server's certificate, the only one in the file
    /// * `identity` - The client's certificate and private key
    /// * `min_tls_version` - Minimum TLS version the client accepts
    pub fn pin_certificate(
        server_cert_path: &Path,
        identity: &TlsIdentityFiles,
        min_tls_version: MinTlsVersion,
    ) -> Result<Self, TlsError> {
        let config = sfio_rustls_config::client::self_signed(
            min_tls_version.versions(),
            server_cert_path,
            &identity.certificate_path,
            &identity.private_key_path,
            identity.password.as_deref(),
        )
        .map_err(TlsError::config)?;

        Ok(Self::new(no_server_name(), config))
    }

    fn authority(
        server_name: Option<ServerName<'static>>,
        ca_cert_path: &Path,
        identity: &TlsIdentityFiles,
        min_tls_version: MinTlsVersion,
    ) -> Result<Self, TlsError> {
        let name_verification = match server_name {
            Some(_) => ServerNameVerification::SanOrCommonName,
            None => ServerNameVerification::DisableNameVerification,
        };
        let config = sfio_rustls_config::client::authority(
            min_tls_version.versions(),
            name_verification,
            ca_cert_path,
            &identity.certificate_path,
            &identity.private_key_path,
            identity.password.as_deref(),
        )
        .map_err(TlsError::config)?;

        Ok(Self::new(
            server_name.unwrap_or_else(no_server_name),
            config,
        ))
    }

    fn new(server_name: ServerName<'static>, mut config: rustls::ClientConfig) -> Self {
        // a resumed session skips the check of the server's certificate, and rustls sets no limit on
        // how long a session can be resumed again and again, even after the certificate expires
        config.resumption = Resumption::disabled();
        Self {
            server_name,
            config: Arc::new(config),
        }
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

/// The server name of a configuration that doesn't check it: an IP address, so that the client
/// doesn't send an SNI extension
fn no_server_name() -> ServerName<'static> {
    ServerName::IpAddress(IpAddr::V4(Ipv4Addr::UNSPECIFIED).into())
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
            let config = client_config(MinTlsVersion::V1_2);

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
