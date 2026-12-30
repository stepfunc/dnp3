// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use tokio::time::Sleep;

/// How long a TLS handshake may take, on either side of the connection, so that a peer that stalls
/// its handshake can't hold up whatever is waiting for it
pub(crate) const TLS_HANDSHAKE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Why a TLS handshake didn't produce a session
#[derive(Debug, thiserror::Error)]
pub(crate) enum HandshakeError {
    /// The peer didn't complete the handshake within [`TLS_HANDSHAKE_TIMEOUT`]
    #[error("the TLS handshake didn't complete within {} seconds", TLS_HANDSHAKE_TIMEOUT.as_secs())]
    Timeout,
    /// The handshake failed
    #[error("the TLS handshake failed: {0}")]
    Failed(std::io::Error),
}

impl HandshakeError {
    /// Log why a server's handshake with `peer` didn't produce a session
    pub(crate) fn log(&self, peer: std::net::SocketAddr) {
        match self {
            Self::Timeout => tracing::warn!(
                "TLS handshake with {peer} didn't complete within {} seconds",
                TLS_HANDSHAKE_TIMEOUT.as_secs()
            ),
            Self::Failed(err) => {
                tracing::warn!("failed to establish TLS session with {peer}: {err}")
            }
        }
    }
}

/// The timeout of a handshake that starts now, made before the handshake first runs so that a
/// delay in running it counts too
pub(super) fn handshake_timeout() -> Sleep {
    tokio::time::sleep(TLS_HANDSHAKE_TIMEOUT)
}

/// Run the handshake `start` begins, giving up if it doesn't complete before `timeout`
///
/// It takes the function that begins the handshake, not the handshake's future: a future passed
/// in would be held twice while it runs, as the argument and in the race, which adds about 1,000
/// bytes to the future of every channel that can use TLS.
pub(super) async fn handshake<S, H>(timeout: Sleep, start: H) -> Result<S, HandshakeError>
where
    H: AsyncFnOnce() -> std::io::Result<S>,
{
    tokio::select! {
        biased;
        result = start() => result.map_err(HandshakeError::Failed),
        () = timeout => Err(HandshakeError::Timeout),
    }
}
