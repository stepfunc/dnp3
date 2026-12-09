// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::io::ErrorKind;

#[cfg(feature = "enable-tls")]
use tokio::io::AsyncWrite;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::decode::PhysDecodeLevel;
use crate::phys::display::PhysDisplay;
use crate::phys::udp::UdpLayer;
use crate::phys::PhysAddr;

/// A physical layer: one of those a session can run over
pub(crate) enum PhysLayer {
    Tcp(tokio::net::TcpStream),
    Udp(UdpLayer),
    /// TLS type is boxed because its size is huge
    #[cfg(feature = "enable-tls")]
    Tls(Box<tokio_rustls::TlsStream<tokio::net::TcpStream>>),
    #[cfg(feature = "serial")]
    Serial(tokio_serial::SerialStream),
    #[cfg(test)]
    Mock(sfio_tokio_mock_io::Mock),
    /// a stream with a bounded buffer, so writes can wait on the peer
    #[cfg(test)]
    Duplex(tokio::io::DuplexStream),
    /// TLS over a [`Self::Duplex`] stream, flushed like [`Self::Tls`]
    #[cfg(all(test, feature = "enable-tls"))]
    TlsDuplex(Box<tokio_rustls::TlsStream<tokio::io::DuplexStream>>),
}

impl std::fmt::Debug for PhysLayer {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::Tcp(_) => f.write_str("Tcp"),
            Self::Udp(_) => f.write_str("Udp"),
            #[cfg(feature = "enable-tls")]
            Self::Tls(_) => f.write_str("Tls"),
            #[cfg(feature = "serial")]
            Self::Serial(_) => f.write_str("Serial"),
            #[cfg(test)]
            Self::Mock(_) => f.write_str("Mock"),
            #[cfg(test)]
            Self::Duplex(_) => f.write_str("Duplex"),
            #[cfg(all(test, feature = "enable-tls"))]
            Self::TlsDuplex(_) => f.write_str("TlsDuplex"),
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

    #[cfg(feature = "enable-tls")]
    pub(crate) fn tls(stream: tokio_rustls::TlsStream<tokio::net::TcpStream>) -> Self {
        Self::Tls(Box::new(stream))
    }

    #[cfg(feature = "serial")]
    pub(crate) fn serial(stream: tokio_serial::SerialStream) -> Self {
        Self::Serial(stream)
    }

    #[cfg(test)]
    pub(crate) fn mock(mock: sfio_tokio_mock_io::Mock) -> Self {
        Self::Mock(mock)
    }

    #[cfg(test)]
    pub(crate) fn duplex(stream: tokio::io::DuplexStream) -> Self {
        Self::Duplex(stream)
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
            #[cfg(feature = "enable-tls")]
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
            Self::Mock(x) => {
                let count = x.read(buffer).await?;
                (count, PhysAddr::NONE)
            }
            #[cfg(test)]
            Self::Duplex(x) => {
                let count = x.read(buffer).await?;
                (count, PhysAddr::NONE)
            }
            #[cfg(all(test, feature = "enable-tls"))]
            Self::TlsDuplex(x) => {
                let count = x.read(buffer).await?;
                (count, PhysAddr::NONE)
            }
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

    /// Write a frame to `addr`, logging it first
    ///
    /// A stream takes the whole frame, and a TLS stream is flushed afterwards: tokio-rustls
    /// returns from a write once rustls has accepted the plaintext, even if the ciphertext isn't
    /// on the socket yet. A datagram goes out whole or not at all. A write that is dropped before
    /// it completes may have sent part of the frame, so the drivers end the connection then.
    pub(crate) async fn write_frame(
        &mut self,
        frame: &[u8],
        addr: PhysAddr,
        level: PhysDecodeLevel,
    ) -> Result<(), std::io::Error> {
        if level.enabled() {
            tracing::info!("PHYS TX - {}", PhysDisplay::new(level, frame));
        }

        match self {
            Self::Tcp(x) => x.write_all(frame).await,
            Self::Udp(x) => x.write_all(frame, addr).await,
            #[cfg(feature = "enable-tls")]
            Self::Tls(x) => write_flushed(x.as_mut(), frame).await,
            #[cfg(feature = "serial")]
            Self::Serial(x) => x.write_all(frame).await,
            #[cfg(test)]
            Self::Mock(x) => x.write_all(frame).await,
            #[cfg(test)]
            Self::Duplex(x) => x.write_all(frame).await,
            #[cfg(all(test, feature = "enable-tls"))]
            Self::TlsDuplex(x) => write_flushed(x.as_mut(), frame).await,
        }
    }
}

/// Write all of `frame` to a TLS stream, then flush it, so the ciphertext reaches the socket
#[cfg(feature = "enable-tls")]
async fn write_flushed<S: AsyncWrite + Unpin>(
    stream: &mut S,
    frame: &[u8],
) -> Result<(), std::io::Error> {
    stream.write_all(frame).await?;
    stream.flush().await
}
