// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Handshakes over an in-memory pipe that pin how the client and server configurations apply
//! each way of trusting the peer, the subject name and the minimum TLS version

use std::assert_matches;
use std::future::Future;
use std::io::ErrorKind;
use std::path::Path;
use std::sync::Arc;

use sfio_rustls_config::{ClientNameVerification, ProtocolVersions, ServerNameVerification};
use tokio::io::{AsyncReadExt, DuplexStream};
use tokio_rustls::rustls;
use tokio_rustls::rustls::client::ResolvesClientCert;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::rustls::sign::CertifiedKey;
use tokio_rustls::rustls::{
    AlertDescription, CertificateError, HandshakeKind, PeerIncompatible, ProtocolVersion,
    SignatureScheme,
};
use tokio_rustls::{TlsAcceptor, TlsConnector};

use crate::tcp::accept::test_util::PIPE;
use crate::tcp::tls::{
    HandshakeError, MinTlsVersion, TlsClientConfig, TlsError, TlsIdentityFiles, TlsServerConfig,
};
use crate::util::test_support::tls::{
    ca_chain, cert, client_config, identity, rustls_client, rustls_server, server_config,
};
use crate::util::test_support::watchdog;

/// The subject name of both certificates the authority issued
const NAME: &str = "test.com";

/// How the configurations validate the peer, by the constructor they come from
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Trust {
    /// `trust_ca`
    Authority,
    /// `trust_ca_any_name`
    AnyName,
    /// `pin_certificate`
    Pinned,
}

const TRUST: [Trust; 3] = [Trust::Authority, Trust::AnyName, Trust::Pinned];

/// A client presenting the first entity's certificate
fn client(trust: Trust, min: MinTlsVersion) -> TlsClientConfig {
    match trust {
        Trust::Authority => ca_client(NAME, min),
        Trust::AnyName => any_name_client(&ca_chain("ca_cert.pem"), min),
        Trust::Pinned => client_config(min),
    }
}

/// A server presenting the second entity's certificate
fn server(trust: Trust, min: MinTlsVersion) -> TlsServerConfig {
    match trust {
        Trust::Authority => ca_server(NAME, min),
        Trust::AnyName => any_name_server(&ca_chain("ca_cert.pem"), min),
        Trust::Pinned => server_config(min),
    }
}

/// A client presenting the first entity's certificate and trusting servers with `name`
fn ca_client(name: &str, min: MinTlsVersion) -> TlsClientConfig {
    let identity = identity(ca_chain, "entity1");
    TlsClientConfig::trust_ca(name, &ca_chain("ca_cert.pem"), &identity, min).unwrap()
}

/// A server presenting the second entity's certificate and trusting clients with `name`
fn ca_server(name: &str, min: MinTlsVersion) -> TlsServerConfig {
    let identity = identity(ca_chain, "entity2");
    TlsServerConfig::trust_ca(name, &ca_chain("ca_cert.pem"), &identity, min).unwrap()
}

/// A client presenting the first entity's certificate and trusting any server of `authority`
fn any_name_client(authority: &Path, min: MinTlsVersion) -> TlsClientConfig {
    let identity = identity(ca_chain, "entity1");
    TlsClientConfig::trust_ca_any_name(authority, &identity, min).unwrap()
}

/// A server presenting the second entity's certificate and trusting any client of `authority`
fn any_name_server(authority: &Path, min: MinTlsVersion) -> TlsServerConfig {
    let identity = identity(ca_chain, "entity2");
    TlsServerConfig::trust_ca_any_name(authority, &identity, min).unwrap()
}

/// A peer that would complete a handshake with [`server`], built without this crate's configuration
fn peer_client(trust: Trust, versions: ProtocolVersions) -> rustls::ClientConfig {
    match trust {
        Trust::Authority | Trust::AnyName => sfio_rustls_config::client::authority(
            versions,
            ServerNameVerification::SanOrCommonName,
            &ca_chain("ca_cert.pem"),
            &ca_chain("entity1_cert.pem"),
            &ca_chain("entity1_key.pem"),
            None,
        )
        .unwrap(),
        Trust::Pinned => rustls_client(versions),
    }
}

/// A peer that would complete a handshake with [`client`], built without this crate's configuration
fn peer_server(trust: Trust, versions: ProtocolVersions) -> rustls::ServerConfig {
    match trust {
        Trust::Authority | Trust::AnyName => sfio_rustls_config::server::authority(
            versions,
            ClientNameVerification::None,
            &ca_chain("ca_cert.pem"),
            &ca_chain("entity2_cert.pem"),
            &ca_chain("entity2_key.pem"),
            None,
        )
        .unwrap(),
        Trust::Pinned => rustls_server(versions),
    }
}

fn tls12_only() -> ProtocolVersions {
    ProtocolVersions::new().enable_v12()
}

fn any_version() -> ProtocolVersions {
    MinTlsVersion::V1_2.versions()
}

/// Every kind of trust, with peers that negotiate TLS 1.2 and 1.3
fn trust_and_versions() -> impl Iterator<Item = (Trust, ProtocolVersions)> {
    TRUST
        .into_iter()
        .flat_map(|trust| [(trust, tls12_only()), (trust, any_version())])
}

/// Replaces the certificate chain a peer client presents
#[derive(Debug)]
enum ClientChain {
    /// Present no certificate
    Nothing,
    /// Present the configured certificate with a copy of itself as an intermediate
    WithIntermediate(Arc<dyn ResolvesClientCert>),
}

impl ResolvesClientCert for ClientChain {
    fn resolve(
        &self,
        root_hint_subjects: &[&[u8]],
        sigschemes: &[SignatureScheme],
    ) -> Option<Arc<CertifiedKey>> {
        match self {
            Self::Nothing => None,
            Self::WithIntermediate(inner) => {
                let key = inner.resolve(root_hint_subjects, sigschemes)?;
                let chain = key.cert.iter().chain(key.cert.iter()).cloned().collect();
                Some(Arc::new(CertifiedKey::new(chain, key.key.clone())))
            }
        }
    }

    fn has_certs(&self) -> bool {
        matches!(self, Self::WithIntermediate(_))
    }
}

/// Run both sides of a handshake over a pipe
async fn handshake<C: Future, S: Future>(
    client: impl FnOnce(DuplexStream) -> C,
    server: impl FnOnce(DuplexStream) -> S,
) -> (C::Output, S::Output) {
    let (client_io, server_io) = tokio::io::duplex(PIPE);
    tokio::join!(client(client_io), server(server_io))
}

/// Connect a peer client to `io`
async fn connect_peer(
    config: rustls::ClientConfig,
    io: DuplexStream,
) -> std::io::Result<tokio_rustls::client::TlsStream<DuplexStream>> {
    let name = ServerName::try_from(NAME).unwrap();
    TlsConnector::from(Arc::new(config)).connect(name, io).await
}

/// Accept a peer server's side of a handshake on `io`
async fn accept_peer(
    config: rustls::ServerConfig,
    io: DuplexStream,
) -> std::io::Result<tokio_rustls::server::TlsStream<DuplexStream>> {
    TlsAcceptor::from(Arc::new(config)).accept(io).await
}

/// The TLS error that ended a handshake
fn tls_error<T>(result: Result<T, HandshakeError>) -> rustls::Error {
    match result {
        Ok(_) => panic!("the handshake succeeded"),
        Err(HandshakeError::Timeout) => panic!("the handshake timed out"),
        Err(HandshakeError::Failed(err)) => *err
            .into_inner()
            .expect("an error without a cause")
            .downcast::<rustls::Error>()
            .expect("not a TLS error"),
    }
}

// catches a constructor that doesn't pass the password on: the key can't be read without it
#[test]
fn every_constructor_decrypts_the_key_with_its_password() -> Result<(), TlsError> {
    let identity = TlsIdentityFiles::with_password(
        &cert("entity2_cert.pem"),
        &cert("entity2_key_encrypted.pem"),
        "password",
    );
    let (ca, pinned) = (ca_chain("ca_cert.pem"), cert("entity1_cert.pem"));
    let min = MinTlsVersion::V1_2;
    TlsClientConfig::trust_ca(NAME, &ca, &identity, min)?;
    TlsClientConfig::trust_ca_any_name(&ca, &identity, min)?;
    TlsClientConfig::pin_certificate(&pinned, &identity, min)?;
    TlsServerConfig::trust_ca(NAME, &ca, &identity, min)?;
    TlsServerConfig::trust_ca_any_name(&ca, &identity, min)?;
    TlsServerConfig::pin_certificate(&pinned, &identity, min)?;
    Ok(())
}

#[tokio::test]
async fn peers_that_trust_each_other_complete_the_handshake() {
    watchdog(async {
        for trust in TRUST {
            let client = client(trust, MinTlsVersion::V1_2);
            let server = server(trust, MinTlsVersion::V1_2);

            let (client, server) =
                handshake(|io| client.connect(io), |io| server.handle_connection(io)).await;

            assert_eq!(
                client.unwrap().get_ref().1.protocol_version(),
                Some(ProtocolVersion::TLSv1_3)
            );
            server.unwrap();
        }
    })
    .await;
}

#[tokio::test]
async fn client_rejects_a_server_with_another_name() {
    watchdog(async {
        let client = ca_client("other.com", MinTlsVersion::V1_2);
        let server = server(Trust::Authority, MinTlsVersion::V1_2);

        let (client, server) =
            handshake(|io| client.connect(io), |io| server.handle_connection(io)).await;

        let error = tls_error(client);
        assert!(
            matches!(
                error,
                rustls::Error::InvalidCertificate(CertificateError::NotValidForNameContext { .. })
            ),
            "{error:?}"
        );
        server.unwrap_err();
    })
    .await;
}

#[tokio::test]
async fn server_rejects_a_client_with_another_name() {
    watchdog(async {
        let client = client(Trust::Authority, MinTlsVersion::V1_2);
        let server = ca_server("other.com", MinTlsVersion::V1_2);

        let (_, server) =
            handshake(|io| client.connect(io), |io| server.handle_connection(io)).await;

        assert_eq!(
            tls_error(server),
            rustls::Error::InvalidCertificate(CertificateError::NotValidForName)
        );
    })
    .await;
}

#[tokio::test]
async fn any_name_client_rejects_a_server_from_another_authority() {
    watchdog(async {
        // a self-signed CA certificate that didn't issue the server's certificate
        let client = any_name_client(&cert("entity1_cert.pem"), MinTlsVersion::V1_2);
        let server = server(Trust::Authority, MinTlsVersion::V1_2);

        let (client, server) =
            handshake(|io| client.connect(io), |io| server.handle_connection(io)).await;

        assert_eq!(
            tls_error(client),
            rustls::Error::InvalidCertificate(CertificateError::UnknownIssuer)
        );
        server.unwrap_err();
    })
    .await;
}

#[tokio::test]
async fn any_name_server_rejects_a_client_from_another_authority() {
    watchdog(async {
        let client = client(Trust::Authority, MinTlsVersion::V1_2);
        // a self-signed CA certificate that didn't issue the client's certificate
        let server = any_name_server(&cert("entity1_cert.pem"), MinTlsVersion::V1_2);

        let (_, server) =
            handshake(|io| client.connect(io), |io| server.handle_connection(io)).await;

        assert_eq!(
            tls_error(server),
            rustls::Error::InvalidCertificate(CertificateError::UnknownIssuer)
        );
    })
    .await;
}

#[tokio::test]
async fn pinning_client_rejects_a_server_certificate_it_was_not_given() {
    watchdog(async {
        // expects the client's own certificate instead of the server's
        let client = TlsClientConfig::pin_certificate(
            &cert("entity1_cert.pem"),
            &identity(cert, "entity1"),
            MinTlsVersion::V1_2,
        )
        .unwrap();
        let server = server(Trust::Pinned, MinTlsVersion::V1_2);

        let (client, server) =
            handshake(|io| client.connect(io), |io| server.handle_connection(io)).await;

        assert_eq!(
            tls_error(client),
            rustls::Error::InvalidCertificate(CertificateError::UnknownIssuer)
        );
        server.unwrap_err();
    })
    .await;
}

#[tokio::test]
async fn pinning_server_rejects_a_client_certificate_it_was_not_given() {
    watchdog(async {
        let client = client(Trust::Pinned, MinTlsVersion::V1_2);
        // expects the server's own certificate instead of the client's
        let server = TlsServerConfig::pin_certificate(
            &cert("entity2_cert.pem"),
            &identity(cert, "entity2"),
            MinTlsVersion::V1_2,
        )
        .unwrap();

        let (_, server) =
            handshake(|io| client.connect(io), |io| server.handle_connection(io)).await;

        assert_eq!(
            tls_error(server),
            rustls::Error::InvalidCertificate(CertificateError::UnknownIssuer)
        );
    })
    .await;
}

#[tokio::test]
async fn pinning_server_rejects_a_client_that_sends_intermediates() {
    watchdog(async {
        let server = server(Trust::Pinned, MinTlsVersion::V1_2);
        let mut peer = peer_client(Trust::Pinned, any_version());
        peer.client_auth_cert_resolver = Arc::new(ClientChain::WithIntermediate(
            peer.client_auth_cert_resolver.clone(),
        ));

        let (_, server) = handshake(
            |io| connect_peer(peer, io),
            |io| server.handle_connection(io),
        )
        .await;

        assert_matches!(tls_error(server), rustls::Error::General(_));
    })
    .await;
}

#[tokio::test]
async fn servers_reject_a_client_without_a_certificate() {
    watchdog(async {
        for trust in TRUST {
            let server = server(trust, MinTlsVersion::V1_2);
            let mut peer = peer_client(trust, any_version());
            peer.client_auth_cert_resolver = Arc::new(ClientChain::Nothing);

            let (_, server) = handshake(
                |io| connect_peer(peer, io),
                |io| server.handle_connection(io),
            )
            .await;

            assert_eq!(tls_error(server), rustls::Error::NoCertificatesPresented);
        }
    })
    .await;
}

#[tokio::test]
async fn servers_with_minimum_version_1_3_reject_a_1_2_only_client() {
    watchdog(async {
        for trust in TRUST {
            let server = server(trust, MinTlsVersion::V1_3);
            let peer = peer_client(trust, tls12_only());

            let (peer, server) = handshake(
                |io| connect_peer(peer, io),
                |io| server.handle_connection(io),
            )
            .await;

            assert_eq!(
                tls_error(server),
                rustls::Error::PeerIncompatible(PeerIncompatible::Tls12NotOfferedOrEnabled)
            );
            peer.unwrap_err();
        }
    })
    .await;
}

#[tokio::test]
async fn clients_with_minimum_version_1_3_reject_a_1_2_only_server() {
    watchdog(async {
        for trust in TRUST {
            let client = client(trust, MinTlsVersion::V1_3);
            let peer = peer_server(trust, tls12_only());

            let (client, peer) =
                handshake(|io| client.connect(io), |io| accept_peer(peer, io)).await;

            assert_eq!(
                tls_error(client),
                rustls::Error::AlertReceived(AlertDescription::ProtocolVersion)
            );
            peer.unwrap_err();
        }
    })
    .await;
}

#[tokio::test]
async fn minimum_version_1_2_negotiates_1_2_with_a_1_2_only_peer() {
    watchdog(async {
        for trust in TRUST {
            let client = client(trust, MinTlsVersion::V1_2);
            let peer = peer_server(trust, tls12_only());

            let (client, peer) =
                handshake(|io| client.connect(io), |io| accept_peer(peer, io)).await;

            assert_eq!(
                client.unwrap().get_ref().1.protocol_version(),
                Some(ProtocolVersion::TLSv1_2)
            );
            peer.unwrap();

            let server = server(trust, MinTlsVersion::V1_2);
            let peer = peer_client(trust, tls12_only());

            let (peer, server) = handshake(
                |io| connect_peer(peer, io),
                |io| server.handle_connection(io),
            )
            .await;

            server.unwrap();
            assert_eq!(
                peer.unwrap().get_ref().1.protocol_version(),
                Some(ProtocolVersion::TLSv1_2)
            );
        }
    })
    .await;
}

/// Take in the session tickets that a server sent before it closed the connection
async fn read_to_end(mut client: tokio_rustls::client::TlsStream<DuplexStream>) {
    // the server closes without a TLS close_notify, which is an error
    let err = client.read_u8().await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::UnexpectedEof);
}

// catches a client that resumes a session: its peer's certificate wouldn't be checked again
#[tokio::test]
async fn clients_make_a_full_handshake_each_time_they_connect() {
    watchdog(async {
        for (trust, versions) in trust_and_versions() {
            let client = client(trust, MinTlsVersion::V1_2);
            let peer = peer_server(trust, versions);

            for _ in 0..2 {
                let (client, peer) =
                    handshake(|io| client.connect(io), |io| accept_peer(peer.clone(), io)).await;

                let peer = peer.unwrap();
                assert_eq!(peer.get_ref().1.handshake_kind(), Some(HandshakeKind::Full));
                drop(peer);
                read_to_end(client.unwrap()).await;
            }
        }
    })
    .await;
}

// catches a server that lets a client resume a session: its certificate wouldn't be checked again
#[tokio::test]
async fn servers_make_a_full_handshake_each_time_a_client_connects() {
    watchdog(async {
        for (trust, versions) in trust_and_versions() {
            let server = server(trust, MinTlsVersion::V1_2);
            let peer = peer_client(trust, versions);

            for _ in 0..2 {
                let (peer, server) = handshake(
                    |io| connect_peer(peer.clone(), io),
                    |io| server.handle_connection(io),
                )
                .await;

                let peer = peer.unwrap();
                assert_eq!(peer.get_ref().1.handshake_kind(), Some(HandshakeKind::Full));
                drop(server.unwrap());
                read_to_end(peer).await;
            }
        }
    })
    .await;
}
