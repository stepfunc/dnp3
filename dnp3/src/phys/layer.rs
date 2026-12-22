// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::Future;
use std::io::ErrorKind;

#[cfg(feature = "tls")]
use tokio::io::AsyncWrite;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::app::Period;
use crate::decode::PhysDecodeLevel;
use crate::phys::display::PhysDisplay;
use crate::phys::udp::UdpLayer;
use crate::phys::PhysAddr;
use crate::util::deadline::timeout;

/// How long a write may take unless configured otherwise
pub(crate) const DEFAULT_WRITE_TIMEOUT: Period = Period::from_secs(30);

/// How a session uses its physical layer: what it logs of the bytes it reads and writes, and how
/// long one write may take
#[derive(Copy, Clone, Debug)]
pub(crate) struct PhysSettings {
    pub(crate) level: PhysDecodeLevel,
    pub(crate) write_timeout: Period,
}

/// A physical layer: one of those a session can run over
pub(crate) enum PhysLayer {
    Tcp(tokio::net::TcpStream),
    Udp(UdpLayer),
    /// TLS type is boxed because its size is huge
    #[cfg(feature = "tls")]
    Tls(Box<tokio_rustls::TlsStream<tokio::net::TcpStream>>),
    #[cfg(feature = "serial")]
    Serial(tokio_serial::SerialStream),
    #[cfg(test)]
    Test(tests::TestStream),
}

impl std::fmt::Debug for PhysLayer {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::Tcp(_) => f.write_str("Tcp"),
            Self::Udp(_) => f.write_str("Udp"),
            #[cfg(feature = "tls")]
            Self::Tls(_) => f.write_str("Tls"),
            #[cfg(feature = "serial")]
            Self::Serial(_) => f.write_str("Serial"),
            #[cfg(test)]
            Self::Test(_) => f.write_str("Test"),
        }
    }
}

impl PhysLayer {
    pub(crate) fn tcp(stream: tokio::net::TcpStream) -> Self {
        Self::Tcp(stream)
    }

    pub(crate) fn udp(layer: UdpLayer) -> Self {
        Self::Udp(layer)
    }

    #[cfg(feature = "tls")]
    pub(crate) fn tls(stream: tokio_rustls::TlsStream<tokio::net::TcpStream>) -> Self {
        Self::Tls(Box::new(stream))
    }

    #[cfg(feature = "serial")]
    pub(crate) fn serial(stream: tokio_serial::SerialStream) -> Self {
        Self::Serial(stream)
    }

    pub(crate) async fn read(
        &mut self,
        buffer: &mut [u8],
        level: PhysDecodeLevel,
    ) -> Result<(usize, PhysAddr), std::io::Error> {
        let (length, addr) = match self {
            Self::Tcp(x) => {
                let count = x.read(buffer).await?;
                (count, PhysAddr::NONE)
            }
            Self::Udp(x) => x.read(buffer).await?,
            #[cfg(feature = "tls")]
            Self::Tls(x) => {
                let count = x.read(buffer).await?;
                (count, PhysAddr::NONE)
            }
            #[cfg(feature = "serial")]
            Self::Serial(x) => {
                let count = x.read(buffer).await?;
                (count, PhysAddr::NONE)
            }
            #[cfg(test)]
            Self::Test(x) => (x.read(buffer).await?, PhysAddr::NONE),
        };

        if length == 0 {
            return Err(std::io::Error::new(
                ErrorKind::UnexpectedEof,
                "read return 0",
            ));
        }

        if level.enabled() {
            if let Some(x) = buffer.get(0..length) {
                tracing::info!("PHYS RX - {}", PhysDisplay::new(level, x))
            }
        }

        Ok((length, addr))
    }

    /// Write a frame to `addr`, logging it first, or fail with [`ErrorKind::TimedOut`] if the
    /// write takes longer than the write timeout in `settings`
    ///
    /// A stream takes the whole frame, and a TLS stream is flushed afterwards, within the same
    /// timeout: tokio-rustls returns from a write once rustls has accepted the plaintext, even if
    /// the ciphertext isn't on the socket yet. A datagram goes out whole or not at all. A write
    /// that times out, or is dropped before it completes, may have sent part of the frame, so the
    /// drivers end the connection then.
    // an `async fn` would add 48 bytes to the future of a master's session
    pub(crate) fn write_frame<'a>(
        &'a mut self,
        frame: &'a [u8],
        addr: PhysAddr,
        settings: PhysSettings,
    ) -> impl Future<Output = Result<(), std::io::Error>> + 'a {
        if settings.level.enabled() {
            tracing::info!("PHYS TX - {}", PhysDisplay::new(settings.level, frame));
        }

        // a peer that stops reading would otherwise hold the session in this write for as long
        // as the connection lasts: nothing else is done while a write is underway
        let limit = settings.write_timeout;
        async move {
            match timeout(limit, self.write(frame, addr)).await {
                Ok(result) => result,
                Err(_) => {
                    tracing::warn!("write didn't complete within the write timeout of {limit}");
                    Err(ErrorKind::TimedOut.into())
                }
            }
        }
    }

    /// Write all of `frame`, however long that takes
    async fn write(&mut self, frame: &[u8], addr: PhysAddr) -> Result<(), std::io::Error> {
        match self {
            Self::Tcp(x) => x.write_all(frame).await,
            Self::Udp(x) => x.write_all(frame, addr).await,
            #[cfg(feature = "tls")]
            Self::Tls(x) => write_flushed(x.as_mut(), frame).await,
            #[cfg(feature = "serial")]
            Self::Serial(x) => x.write_all(frame).await,
            #[cfg(test)]
            Self::Test(x) => x.write(frame).await,
        }
    }
}

/// Write all of `frame` to a TLS stream, then flush it, so the ciphertext reaches the socket
#[cfg(feature = "tls")]
async fn write_flushed<S: AsyncWrite + Unpin>(
    stream: &mut S,
    frame: &[u8],
) -> Result<(), std::io::Error> {
    stream.write_all(frame).await?;
    stream.flush().await
}

#[cfg(test)]
mod tests {
    use std::pin::pin;
    use std::time::Duration;

    use sfio_tokio_mock_io::Mock;
    use tokio::io::DuplexStream;
    use tokio::time::Instant;

    use super::*;
    use crate::phys::socket::Socket;
    use crate::util::test_support::{longest_delay_from, poll_once, watchdog, MASTER_REQUEST};

    /// The in-memory streams tests run a session over
    pub(crate) enum TestStream {
        Mock(Mock),
        /// a stream with a bounded buffer, so writes can wait on the peer
        Duplex(DuplexStream),
        /// TLS over a [`Self::Duplex`] stream, flushed like [`PhysLayer::Tls`]
        #[cfg(feature = "tls")]
        TlsDuplex(Box<tokio_rustls::TlsStream<DuplexStream>>),
    }

    impl TestStream {
        pub(super) async fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            match self {
                Self::Mock(x) => x.read(buffer).await,
                Self::Duplex(x) => x.read(buffer).await,
                #[cfg(feature = "tls")]
                Self::TlsDuplex(x) => x.read(buffer).await,
            }
        }

        pub(super) async fn write(&mut self, frame: &[u8]) -> std::io::Result<()> {
            match self {
                Self::Mock(x) => x.write_all(frame).await,
                Self::Duplex(x) => x.write_all(frame).await,
                #[cfg(feature = "tls")]
                Self::TlsDuplex(x) => write_flushed(x.as_mut(), frame).await,
            }
        }
    }

    impl PhysLayer {
        pub(crate) fn mock(mock: Mock) -> Self {
            Self::Test(TestStream::Mock(mock))
        }

        pub(crate) fn duplex(stream: DuplexStream) -> Self {
            Self::Test(TestStream::Duplex(stream))
        }
    }

    impl Socket for DuplexStream {
        fn set_nodelay(&self, _: bool) -> std::io::Result<()> {
            Ok(())
        }

        fn into_phys(self) -> PhysLayer {
            PhysLayer::duplex(self)
        }

        #[cfg(feature = "tls")]
        fn into_tls_phys(stream: tokio_rustls::TlsStream<Self>) -> PhysLayer {
            PhysLayer::Test(TestStream::TlsDuplex(Box::new(stream)))
        }
    }

    // catches a write with no timeout, which a peer that stops reading stalls for good, and a
    // timeout reported as another kind of error
    #[tokio::test(start_paused = true)]
    async fn a_write_that_outlasts_the_write_timeout_fails_as_timed_out() {
        watchdog(async {
            // room for part of the frame, and a peer that reads nothing
            let (stream, _peer) = tokio::io::duplex(4);
            let mut phys = PhysLayer::duplex(stream);
            let settings = PhysSettings {
                level: PhysDecodeLevel::Nothing,
                write_timeout: Period::from_secs(2),
            };

            let started = tokio::time::Instant::now();
            let result = phys
                .write_frame(&MASTER_REQUEST, PhysAddr::NONE, settings)
                .await;
            assert_eq!(result.map_err(|err| err.kind()), Err(ErrorKind::TimedOut));
            assert_eq!(started.elapsed(), Duration::from_secs(2));
        })
        .await;
    }

    /// Catches a write timeout added to the clock without the clamp the session's sleeps use:
    /// Tokio rounds a deadline up to its next millisecond without checking for overflow, so one
    /// within a millisecond of the latest instant panics when the timer starts.
    #[tokio::test(start_paused = true)]
    async fn a_write_timeout_ending_just_before_the_latest_instant_does_not_panic() {
        watchdog(async {
            let (stream, _peer) = tokio::io::duplex(4);
            let mut phys = PhysLayer::duplex(stream);
            let limit =
                longest_delay_from(Instant::now()).saturating_sub(Duration::from_micros(500));
            let settings = PhysSettings {
                level: PhysDecodeLevel::Nothing,
                write_timeout: Period::saturating(limit),
            };

            let write = phys.write_frame(&MASTER_REQUEST, PhysAddr::NONE, settings);
            assert!(poll_once(pin!(write)).is_pending());
        })
        .await;
    }
}
