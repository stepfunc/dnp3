// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Physical I/O and datagram handling.

use std::fmt::Write;
pub(crate) mod udp;

pub(crate) use dnp3_core::driver::PhysAddr;

use crate::decode::PhysDecodeLevel;
use std::io::ErrorKind;

use self::udp::UdpLayer;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// A connected stream that a TCP or TLS server session runs over
///
/// Production uses only `TcpStream`. Tests also use in-memory pipes, which wake the peer directly,
/// so that a paused clock doesn't advance while data is in flight.
pub(crate) trait Socket: AsyncRead + AsyncWrite + Unpin + Send + 'static {
    /// Enable or disable `TCP_NODELAY`
    fn set_nodelay(&self, value: bool) -> std::io::Result<()>;

    /// A physical layer that runs a session over this stream
    fn into_phys(self) -> PhysLayer;

    /// A physical layer that runs a session over TLS on this stream
    #[cfg(feature = "enable-tls")]
    fn into_tls_phys(stream: tokio_rustls::TlsStream<Self>) -> PhysLayer
    where
        Self: Sized;
}

impl Socket for tokio::net::TcpStream {
    fn set_nodelay(&self, value: bool) -> std::io::Result<()> {
        tokio::net::TcpStream::set_nodelay(self, value)
    }

    fn into_phys(self) -> PhysLayer {
        PhysLayer::tcp(self)
    }

    #[cfg(feature = "enable-tls")]
    fn into_tls_phys(stream: tokio_rustls::TlsStream<Self>) -> PhysLayer {
        PhysLayer::tls(stream)
    }
}

#[cfg(test)]
impl Socket for tokio::io::DuplexStream {
    fn set_nodelay(&self, _: bool) -> std::io::Result<()> {
        Ok(())
    }

    fn into_phys(self) -> PhysLayer {
        PhysLayer::duplex(self)
    }

    #[cfg(feature = "enable-tls")]
    fn into_tls_phys(stream: tokio_rustls::TlsStream<Self>) -> PhysLayer {
        PhysLayer::TlsDuplex(Box::new(stream))
    }
}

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

pub(crate) struct PhysDisplay<'a> {
    level: PhysDecodeLevel,
    data: &'a [u8],
}

impl<'a> PhysDisplay<'a> {
    pub(crate) fn new(level: PhysDecodeLevel, data: &'a [u8]) -> Self {
        PhysDisplay { level, data }
    }
}

impl std::fmt::Display for PhysDisplay<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{} bytes", self.data.len())?;
        if self.level.data_enabled() {
            format_bytes(f, self.data)?;
        }
        Ok(())
    }
}

/// Write `bytes` in hexadecimal, each line of them on a new line
fn format_bytes(f: &mut std::fmt::Formatter, bytes: &[u8]) -> std::fmt::Result {
    const BYTES_PER_LINE: usize = 18;
    let (whole, rest) = bytes.as_chunks::<BYTES_PER_LINE>();
    let lines = whole
        .iter()
        .map(<[u8; BYTES_PER_LINE]>::as_slice)
        .chain((!rest.is_empty()).then_some(rest));
    for line in lines {
        writeln!(f)?;
        let mut first = true;
        for byte in line {
            if !first {
                f.write_char(' ')?;
            }
            first = false;
            write!(f, "{byte:02X?}")?;
        }
    }
    Ok(())
}

#[cfg(test)]
#[cfg(feature = "enable-tls")]
mod tls_tests {
    use super::{PhysAddr, PhysDecodeLevel, PhysLayer, Socket};
    use crate::util::test_support::LINK_HEADER_LENGTH;

    use std::future::Future;
    use std::pin::pin;
    use std::task::Poll;
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

    use crate::util::test_support::tls::bounded_duplex;
    use crate::util::test_support::{poll_once, MASTER_REPLY};

    // a frame whose ciphertext doesn't fit the duplex
    const FRAME: [u8; 292] = [0xAB; 292];

    async fn with_timeout<F: Future>(future: F) -> F::Output {
        tokio::time::timeout(Duration::from_secs(5), future)
            .await
            .expect("timed out")
    }

    #[tokio::test]
    async fn write_all_alone_can_leave_ciphertext_buffered() {
        let (mut client, _server) = bounded_duplex().await;

        // the server isn't reading, yet the write completes immediately
        assert!(matches!(
            poll_once(pin!(client.write_all(&FRAME))),
            Poll::Ready(Ok(()))
        ));
        assert!(client.get_ref().1.wants_write());
    }

    // catches a frame write that ignores a failed flush, reporting a frame the peer never got as
    // written
    #[tokio::test]
    async fn flushed_frame_write_fails_if_peer_closes_before_flush() {
        let (client, server) = bounded_duplex().await;
        let mut phys = DuplexStream::into_tls_phys(tokio_rustls::TlsStream::from(client));

        let mut write = pin!(phys.write_frame(&FRAME, PhysAddr::NONE, PhysDecodeLevel::Nothing));
        assert!(poll_once(write.as_mut()).is_pending());

        drop(server);

        assert!(with_timeout(write).await.is_err());
    }

    #[tokio::test]
    async fn tls_over_a_duplex_flushes_writes_through_the_phys_layer() {
        let (mut client, mut server) = bounded_duplex().await;
        // ciphertext the server hasn't read fills the duplex
        assert!(matches!(
            poll_once(pin!(client.write_all(&FRAME))),
            Poll::Ready(Ok(()))
        ));
        let mut phys = DuplexStream::into_tls_phys(tokio_rustls::TlsStream::from(client));
        assert!(matches!(phys, PhysLayer::TlsDuplex(_)));

        // a frame whose ciphertext doesn't fit completes once the server has read all of it
        let mut received = [0; 2 * FRAME.len()];
        let (write_result, read_result) = with_timeout(async {
            tokio::join!(
                phys.write_frame(&FRAME, PhysAddr::NONE, PhysDecodeLevel::Nothing),
                server.read_exact(&mut received)
            )
        })
        .await;
        write_result.unwrap();
        read_result.unwrap();
        assert_eq!(received.as_slice(), [FRAME, FRAME].concat());

        // reads return the plaintext
        server.write_all(&MASTER_REPLY).await.unwrap();
        server.flush().await.unwrap();
        let mut buffer = [0; LINK_HEADER_LENGTH];
        let (count, addr) = with_timeout(phys.read(&mut buffer, PhysDecodeLevel::Nothing))
            .await
            .unwrap();
        assert_eq!(
            (count, addr, buffer),
            (MASTER_REPLY.len(), PhysAddr::NONE, MASTER_REPLY)
        );
    }
}
