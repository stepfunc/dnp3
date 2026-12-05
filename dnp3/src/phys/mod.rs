// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Physical I/O, queued link replies, and datagram handling.

mod addr;
pub(crate) mod udp;

pub(crate) use addr::PhysAddr;

use crate::decode::PhysDecodeLevel;
use crate::link::constant::LINK_HEADER_LENGTH;
use crate::link::error::LogicError;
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
        PhysLayer::new(PhysIo::TlsDuplex(Box::new(stream)))
    }
}

/// The physical layers a session can run over
pub(crate) enum PhysIo {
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

/// A physical layer, and the link-layer reply the master is writing
///
/// The master's link layer replies to a frame inside a read that callers race against timers and
/// drop. The reply is queued here and written by [`PhysLayer::finish_reply`], which every later
/// read of a frame and every [`PhysLayer::write`] calls first, so dropping the read neither loses
/// the reply nor leaves part of it ahead of other bytes. The outstation keeps its replies in its
/// core.
pub(crate) struct PhysLayer {
    io: PhysIo,
    reply: PendingReply,
}

/// The progress of writing a link-layer reply
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum PendingReply {
    None,
    /// `frame` has yet to be written to `addr`, from where `progress` says
    Write {
        frame: [u8; LINK_HEADER_LENGTH],
        addr: PhysAddr,
        progress: WriteProgress,
    },
}

impl PendingReply {
    /// Write the rest of the reply to a stream, flushing it afterwards if `flush` is set
    ///
    /// Calling this again after a dropped call resumes where that call stopped.
    #[cfg(test)]
    async fn write_to<S>(&mut self, stream: &mut S, flush: bool) -> Result<(), std::io::Error>
    where
        S: AsyncWrite + Unpin,
    {
        if let Self::Write {
            frame, progress, ..
        } = self
        {
            progress.write(stream, frame, flush).await?;
        }
        *self = Self::None;
        Ok(())
    }
}

/// How many bytes of a frame a stream has taken, and whether [`PhysLayer::write_frame`] started
/// writing it, which is when it logs the frame
///
/// It's kept across dropped writes, so that writing the same frame again resumes where the last
/// write stopped, without losing or repeating any bytes, and without logging the frame again even
/// if no byte was written. Once it reaches the frame's length, the bytes are all written and only
/// a flush remains, for a stream that needs one. It's back at the start once the write completes,
/// whether to a stream or as a datagram.
///
/// A frame is at most 292 bytes, so the count leaves the top bit free to say the write started.
#[derive(Copy, Clone, Default, PartialEq, Eq)]
pub(crate) struct WriteProgress(u16);

impl std::fmt::Debug for WriteProgress {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.debug_struct("WriteProgress")
            .field("written", &self.written())
            .field("started", &(self.0 & Self::STARTED != 0))
            .finish()
    }
}

impl WriteProgress {
    /// the bit that says the write started
    const STARTED: u16 = 0x8000;

    /// the longest frame whose count fits below [`Self::STARTED`]
    const MAX_FRAME: usize = 0x7fff;

    /// Mark the write started, returning true if it wasn't: nothing was written or logged yet
    fn start(&mut self) -> bool {
        let starting = self.is_start();
        self.0 |= Self::STARTED;
        starting
    }

    /// How many bytes of the frame the stream took
    fn written(self) -> usize {
        usize::from(self.0 & !Self::STARTED)
    }

    /// Record that `count` more bytes were written
    #[cfg_attr(all(test, dnp3_no_panic), no_panic::no_panic)]
    fn wrote(&mut self, count: usize) {
        // a write takes at most the rest of the frame, so `count` fits
        self.0 = self
            .0
            .saturating_add(u16::try_from(count).unwrap_or(u16::MAX));
    }

    /// Write the rest of `frame` to a stream, flushing it afterwards if `flush` is set, and start
    /// over for the next frame once it's done
    ///
    /// Each step is a single write or flush, which a dropped future either made or didn't, so
    /// calling this again with the same frame resumes where the last call stopped. tokio-rustls
    /// returns from a write once rustls has accepted the plaintext, even if the resulting
    /// ciphertext could not yet be written to the socket, so a TLS stream must be flushed; a
    /// call that resumes a flush doesn't write the frame again.
    ///
    /// A frame longer than [`Self::MAX_FRAME`] bytes is refused with [`ErrorKind::InvalidInput`]
    /// before anything is written.
    pub(crate) async fn write<S>(
        &mut self,
        stream: &mut S,
        frame: &[u8],
        flush: bool,
    ) -> Result<(), std::io::Error>
    where
        S: AsyncWrite + Unpin,
    {
        // a link frame is at most 292 bytes
        if frame.len() > Self::MAX_FRAME {
            return Err(ErrorKind::InvalidInput.into());
        }
        while let Some(rest) = frame.get(self.written()..).filter(|x| !x.is_empty()) {
            let count = stream.write(rest).await?;
            if count == 0 {
                return Err(ErrorKind::WriteZero.into());
            }
            self.wrote(count);
        }
        if flush {
            stream.flush().await?;
        }
        *self = Self::default();
        Ok(())
    }

    fn is_start(self) -> bool {
        self == Self::default()
    }
}

impl PhysIo {
    /// Write `bytes` to `addr`: a datagram whole or not at all, and a stream from where
    /// `progress` says, flushing a TLS stream afterwards
    async fn write_resumable(
        &mut self,
        bytes: &[u8],
        addr: PhysAddr,
        progress: &mut WriteProgress,
    ) -> Result<(), std::io::Error> {
        match self {
            Self::Tcp(x) => progress.write(x, bytes, false).await,
            Self::Udp(x) => {
                // kept while the send is pending, so a dropped send doesn't log the frame again
                x.write_all(bytes, addr).await?;
                *progress = WriteProgress::default();
                Ok(())
            }
            #[cfg(feature = "enable-tls")]
            Self::Tls(x) => progress.write(x.as_mut(), bytes, true).await,
            #[cfg(feature = "serial")]
            Self::Serial(x) => progress.write(x, bytes, false).await,
            #[cfg(test)]
            Self::Mock(x) => progress.write(x, bytes, false).await,
            #[cfg(test)]
            Self::Duplex(x) => progress.write(x, bytes, false).await,
            #[cfg(all(test, feature = "enable-tls"))]
            Self::TlsDuplex(x) => progress.write(x.as_mut(), bytes, true).await,
        }
    }
}

impl std::fmt::Debug for PhysLayer {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self.io {
            PhysIo::Tcp(_) => f.write_str("Tcp"),
            PhysIo::Udp(_) => f.write_str("Udp"),
            #[cfg(feature = "enable-tls")]
            PhysIo::Tls(_) => f.write_str("Tls"),
            #[cfg(feature = "serial")]
            PhysIo::Serial(_) => f.write_str("Serial"),
            #[cfg(test)]
            PhysIo::Mock(_) => f.write_str("Mock"),
            #[cfg(test)]
            PhysIo::Duplex(_) => f.write_str("Duplex"),
            #[cfg(all(test, feature = "enable-tls"))]
            PhysIo::TlsDuplex(_) => f.write_str("TlsDuplex"),
        }
    }
}

impl PhysLayer {
    fn new(io: PhysIo) -> Self {
        Self {
            io,
            reply: PendingReply::None,
        }
    }

    pub(crate) fn tcp(stream: tokio::net::TcpStream) -> Self {
        Self::new(PhysIo::Tcp(stream))
    }

    pub(crate) fn udp(layer: UdpLayer) -> Self {
        Self::new(PhysIo::Udp(layer))
    }

    #[cfg(feature = "enable-tls")]
    pub(crate) fn tls(stream: tokio_rustls::TlsStream<tokio::net::TcpStream>) -> Self {
        Self::new(PhysIo::Tls(Box::new(stream)))
    }

    #[cfg(feature = "serial")]
    pub(crate) fn serial(stream: tokio_serial::SerialStream) -> Self {
        Self::new(PhysIo::Serial(stream))
    }

    #[cfg(test)]
    pub(crate) fn mock(mock: sfio_tokio_mock_io::Mock) -> Self {
        Self::new(PhysIo::Mock(mock))
    }

    #[cfg(test)]
    pub(crate) fn duplex(stream: tokio::io::DuplexStream) -> Self {
        Self::new(PhysIo::Duplex(stream))
    }

    #[cfg(test)]
    pub(crate) fn io(&self) -> &PhysIo {
        &self.io
    }

    /// Whether reads return whole datagrams, truncating any that don't fit
    pub(crate) fn is_datagram_socket(&self) -> bool {
        matches!(self.io, PhysIo::Udp(_))
    }

    /// Queue a link-layer reply, which [`Self::finish_reply`] writes
    ///
    /// Fails if the last reply hasn't been finished.
    pub(crate) fn queue_reply(
        &mut self,
        frame: [u8; LINK_HEADER_LENGTH],
        addr: PhysAddr,
        level: PhysDecodeLevel,
    ) -> Result<(), LogicError> {
        if self.reply != PendingReply::None {
            return Err(LogicError::Write);
        }
        if level.enabled() {
            tracing::info!("PHYS TX - {}", PhysDisplay::new(level, &frame));
        }
        self.reply = PendingReply::Write {
            frame,
            addr,
            progress: WriteProgress::default(),
        };
        Ok(())
    }

    /// Write the rest of a queued reply, if there is one
    ///
    /// The future can be dropped and called again without losing or repeating any bytes. A reply
    /// that fails to write is abandoned, since the error ends the session.
    pub(crate) async fn finish_reply(&mut self) -> Result<(), std::io::Error> {
        let PendingReply::Write {
            frame,
            addr,
            progress,
        } = &mut self.reply
        else {
            return Ok(());
        };
        let result = self.io.write_resumable(frame, *addr, progress).await;
        self.reply = PendingReply::None;
        result
    }

    pub(crate) async fn read(
        &mut self,
        buffer: &mut [u8],
        level: PhysDecodeLevel,
    ) -> Result<(usize, PhysAddr), std::io::Error> {
        let (length, addr) = match &mut self.io {
            PhysIo::Tcp(x) => {
                let count = x.read(buffer).await?;
                (count, PhysAddr::NONE)
            }
            PhysIo::Udp(x) => x.read(buffer).await?,
            #[cfg(feature = "enable-tls")]
            PhysIo::Tls(x) => {
                let count = x.read(buffer).await?;
                (count, PhysAddr::NONE)
            }
            #[cfg(feature = "serial")]
            PhysIo::Serial(x) => {
                let count = x.read(buffer).await?;
                (count, PhysAddr::NONE)
            }
            #[cfg(test)]
            PhysIo::Mock(x) => {
                let count = x.read(buffer).await?;
                (count, PhysAddr::NONE)
            }
            #[cfg(test)]
            PhysIo::Duplex(x) => {
                let count = x.read(buffer).await?;
                (count, PhysAddr::NONE)
            }
            #[cfg(all(test, feature = "enable-tls"))]
            PhysIo::TlsDuplex(x) => {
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

    /// Write a frame to `addr`, resuming where an earlier call with the same frame and `progress`
    /// stopped
    ///
    /// A stream takes the frame in single writes that `progress` records, so the future can be
    /// dropped and called again without losing or repeating any bytes; it's back at the start once
    /// this succeeds. A datagram goes out whole or not at all. The frame is logged when its write
    /// starts, so once however often a call is dropped and made again. Unlike [`Self::write`], it
    /// doesn't finish a queued reply first: its caller has its own replies.
    pub(crate) async fn write_frame(
        &mut self,
        frame: &[u8],
        addr: PhysAddr,
        progress: &mut WriteProgress,
        level: PhysDecodeLevel,
    ) -> Result<(), std::io::Error> {
        if progress.start() && level.enabled() {
            tracing::info!("PHYS TX - {}", PhysDisplay::new(level, frame));
        }

        self.io.write_resumable(frame, addr, progress).await
    }

    pub(crate) async fn write(
        &mut self,
        data: &[u8],
        addr: PhysAddr,
        level: PhysDecodeLevel,
    ) -> Result<(), std::io::Error> {
        self.finish_reply().await?;

        if level.enabled() {
            tracing::info!("PHYS TX - {}", PhysDisplay::new(level, data));
        }

        match &mut self.io {
            PhysIo::Tcp(x) => x.write_all(data).await,
            PhysIo::Udp(x) => x.write_all(data, addr).await,
            #[cfg(feature = "enable-tls")]
            PhysIo::Tls(x) => write_all_and_flush(x, data).await,
            #[cfg(feature = "serial")]
            PhysIo::Serial(x) => x.write_all(data).await,
            #[cfg(test)]
            PhysIo::Mock(x) => x.write_all(data).await,
            #[cfg(test)]
            PhysIo::Duplex(x) => x.write_all(data).await,
            #[cfg(all(test, feature = "enable-tls"))]
            PhysIo::TlsDuplex(x) => write_all_and_flush(x, data).await,
        }
    }
}

/// Write all of the data and then flush the stream
///
/// tokio-rustls returns from a write once rustls has accepted the plaintext, even if the
/// resulting ciphertext could not yet be written to the socket. Nothing sends the buffered
/// ciphertext until the next write or flush, so TLS writes must be flushed.
#[cfg(feature = "enable-tls")]
async fn write_all_and_flush<S>(stream: &mut S, data: &[u8]) -> Result<(), std::io::Error>
where
    S: tokio::io::AsyncWrite + Unpin,
{
    stream.write_all(data).await?;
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
            crate::util::decode::format_bytes(f, self.data)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod reply_tests {
    use super::{PendingReply, PhysAddr, PhysDecodeLevel, PhysLayer, WriteProgress};

    use std::io::ErrorKind;
    use std::pin::{pin, Pin};
    use std::task::{Context, Poll, Waker};

    use tokio::io::AsyncReadExt;

    use crate::util::test_support::{
        poll_once, watchdog, WallClockBound, OUTSTATION_REPLY, OUTSTATION_REQUEST,
    };

    fn written(count: u16) -> PendingReply {
        PendingReply::Write {
            frame: OUTSTATION_REPLY,
            addr: PhysAddr::NONE,
            progress: WriteProgress(count),
        }
    }

    #[tokio::test]
    async fn reply_resumes_after_cancelled_partial_writes_to_a_stream() {
        watchdog(async {
            // the stream holds 4 bytes, so the 10-byte reply goes out in parts
            let (local, mut peer) = tokio::io::duplex(4);
            let mut phys = PhysLayer::duplex(local);
            phys.queue_reply(OUTSTATION_REPLY, PhysAddr::NONE, PhysDecodeLevel::Nothing)
                .unwrap();

            // each attempt writes what fits, and is then cancelled
            assert!(poll_once(pin!(phys.finish_reply())).is_pending());
            assert_eq!(phys.reply, written(4));
            let mut received = [0; 4];
            peer.read_exact(&mut received).await.unwrap();
            assert!(poll_once(pin!(phys.finish_reply())).is_pending());
            assert_eq!(phys.reply, written(8));

            // the next write sends the rest of the reply before its own data
            let data = [0xAA, 0xBB, 0xCC];
            let mut rest = [0; 9];
            let (write, read) = tokio::join!(
                phys.write(&data, PhysAddr::NONE, PhysDecodeLevel::Nothing),
                peer.read_exact(&mut rest)
            );
            write.unwrap();
            read.unwrap();

            assert_eq!(
                [&received[..], &rest[..]].concat(),
                [&OUTSTATION_REPLY[..], &data[..]].concat()
            );
            assert_eq!(phys.reply, PendingReply::None);
        })
        .await;
    }

    // catches a frame write that doesn't keep its progress across a dropped call, such as a plain
    // `write_all`, which sends the bytes the peer already has again
    #[tokio::test]
    async fn frame_resumes_after_a_cancelled_partial_write_to_a_stream() {
        watchdog(async {
            // the stream holds 4 bytes, so the 10-byte frame goes out in parts
            let (local, mut peer) = tokio::io::duplex(4);
            let mut phys = PhysLayer::duplex(local);
            let frame = OUTSTATION_REQUEST;
            let mut progress = WriteProgress::default();
            let level = PhysDecodeLevel::Nothing;
            let mut received = [0; 10];

            let write = phys.write_frame(&frame, PhysAddr::NONE, &mut progress, level);
            assert!(poll_once(pin!(write)).is_pending());
            assert_eq!(progress, WriteProgress(WriteProgress::STARTED | 4));
            peer.read_exact(&mut received[..4]).await.unwrap();

            let (write, read) = tokio::join!(
                phys.write_frame(&frame, PhysAddr::NONE, &mut progress, level),
                peer.read_exact(&mut received[4..])
            );
            write.unwrap();
            read.unwrap();
            assert_eq!(received, frame);
            assert_eq!(progress, WriteProgress::default());

            // and nothing after it
            drop(phys);
            let mut rest = Vec::new();
            peer.read_to_end(&mut rest).await.unwrap();
            assert_eq!(rest, []);
        })
        .await;
    }

    // catches a frame write that doesn't record that it started when a full stream takes none of
    // the frame, which logs the frame again each time the call is dropped and made again, as a
    // read arm racing a timer does; and one that is still marked started once it completes, which
    // doesn't log the next frame
    #[tokio::test]
    async fn frame_write_that_stalls_before_its_first_byte_has_started_until_it_completes() {
        watchdog(async {
            let (local, mut peer) = tokio::io::duplex(10);
            let mut phys = PhysLayer::duplex(local);
            let mut progress = WriteProgress::default();
            let level = PhysDecodeLevel::Nothing;
            // the first frame fills the stream
            phys.write_frame(&OUTSTATION_REPLY, PhysAddr::NONE, &mut progress, level)
                .await
                .unwrap();
            assert_eq!(progress, WriteProgress::default());

            let frame = OUTSTATION_REQUEST;
            for _ in 0..2 {
                let write = phys.write_frame(&frame, PhysAddr::NONE, &mut progress, level);
                assert!(poll_once(pin!(write)).is_pending());
                assert_eq!(progress, WriteProgress(WriteProgress::STARTED));
            }

            let mut received = [0; 20];
            let (write, read) = tokio::join!(
                phys.write_frame(&frame, PhysAddr::NONE, &mut progress, level),
                peer.read_exact(&mut received)
            );
            write.unwrap();
            read.unwrap();
            assert_eq!(received, [OUTSTATION_REPLY, frame].concat()[..]);
            assert_eq!(progress, WriteProgress::default());
        })
        .await;
    }

    // catches a bound that admits a frame long enough to reach the started bit: a stream that
    // takes it whole saturates the count, which then never reaches the frame's length, so the
    // write offers its last byte forever
    #[test]
    fn stream_write_refuses_a_frame_whose_count_would_reach_the_started_bit() {
        let _bound = WallClockBound::new();
        let started = WriteProgress(WriteProgress::STARTED);
        let frame = vec![0xAB; 0x8000];

        let mut progress = started;
        let mut stream = Vec::new();
        let result = poll_once(pin!(progress.write(&mut stream, &frame, false)));
        assert_eq!(
            result.map_err(|err| err.kind()),
            Poll::Ready(Err(ErrorKind::InvalidInput))
        );
        assert_eq!(stream, []);
        assert_eq!(progress, started);

        let frame = &frame[..0x7fff];
        let result = poll_once(pin!(progress.write(&mut stream, frame, false)));
        assert_eq!(result.map_err(|err| err.kind()), Poll::Ready(Ok(())));
        assert_eq!(stream, frame);
        assert_eq!(progress, WriteProgress::default());
    }

    /// Properties of writing a link reply that a cancelled call left unfinished:
    ///
    /// - `a_reply_resumes_where_a_cancelled_write_stopped`: writing a reply to a stream that takes
    ///   it in arbitrary parts and stalls writes and flushes, with each call dropped after an
    ///   arbitrary number of polls, sends every byte once and in order, and a stream that needs
    ///   it is flushed after the last byte.
    /// - `a_write_follows_the_whole_reply`: however often finishing a reply to a duplex with
    ///   little room is cancelled, a following write sends the rest of the reply and then its own
    ///   data, and leaves no reply pending.
    ///
    /// Both oracles are independent. The first checks after every call that the stream holds
    /// exactly the bytes the reply counts as written (`consistent`, itself checked by
    /// `consistency_rejects_lost_repeated_and_unflushed_bytes`); the second compares what the
    /// peer received with the frame followed by the data.
    ///
    /// The first draws any frame, whether the stream must be flushed, writes that accept nothing,
    /// one byte, a few, about the frame's length or more, mostly stalling after progress, up to 5
    /// flushes that mostly stall, and up to 11 calls, each polled up to 4 times and mostly once. It
    /// is built to reach a call dropped before any byte, in the middle of the frame and while
    /// flushing, and a flush resumed by the last call. The second draws a duplex of 1 to 12 bytes,
    /// up to 15 steps that each either poll `finish_reply` up to 3 times or let the peer read up
    /// to 12 bytes, and a write of 1 to 20 bytes, so the reply is untouched, partly written or
    /// done when the write starts. A duplex isn't flushed, so only the first reaches a pending
    /// flush, which `reply_resumes_a_cancelled_flush` also pins over TLS. Datagram replies, which
    /// carry a physical address, aren't generated. Each case runs under the watchdog, since a
    /// call that loops forever inside one poll would otherwise hang the test.
    mod properties {
        use super::*;
        use crate::link::constant::LINK_HEADER_LENGTH;

        use std::collections::VecDeque;

        use proptest::prelude::*;
        use tokio::io::{AsyncRead, AsyncWrite, DuplexStream, ReadBuf};

        type Frame = [u8; LINK_HEADER_LENGTH];

        /// A stream that accepts as many bytes per write as its script says and completes or
        /// stalls each flush as scripted, then accepts everything once the script runs out
        #[derive(Default)]
        struct ScriptedStream {
            /// how many bytes each write accepts, where 0 stalls the write
            writes: VecDeque<usize>,
            /// whether each flush completes
            flushes: VecDeque<bool>,
            received: Vec<u8>,
            /// how many bytes had been received when a flush last completed
            flushed: Option<usize>,
        }

        impl AsyncWrite for ScriptedStream {
            fn poll_write(
                self: Pin<&mut Self>,
                _: &mut Context<'_>,
                buf: &[u8],
            ) -> Poll<std::io::Result<usize>> {
                let this = self.get_mut();
                match this.writes.pop_front() {
                    Some(0) => Poll::Pending,
                    capacity => {
                        let count = capacity.map_or(buf.len(), |x| x.min(buf.len()));
                        this.received.extend(buf.iter().take(count));
                        Poll::Ready(Ok(count))
                    }
                }
            }

            fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
                let this = self.get_mut();
                if this.flushes.pop_front() == Some(false) {
                    return Poll::Pending;
                }
                this.flushed = Some(this.received.len());
                Poll::Ready(Ok(()))
            }

            fn poll_shutdown(
                self: Pin<&mut Self>,
                _: &mut Context<'_>,
            ) -> Poll<std::io::Result<()>> {
                Poll::Ready(Ok(()))
            }
        }

        /// Whether the reply's progress agrees with what the stream received: the stream holds
        /// exactly the bytes the reply counts as written, in order and once each, and a reply
        /// to a stream that must be flushed isn't finished until a flush follows its last byte
        fn consistent(
            reply: PendingReply,
            frame: Frame,
            stream: &ScriptedStream,
            flush: bool,
        ) -> bool {
            match reply {
                // with every byte written, only a stream that must be flushed is still waiting
                PendingReply::Write {
                    frame: queued,
                    progress: WriteProgress(written),
                    ..
                } => {
                    queued == frame
                        && frame.get(..usize::from(written)) == Some(stream.received.as_slice())
                        && (usize::from(written) < LINK_HEADER_LENGTH || flush)
                }
                PendingReply::None => {
                    stream.received == frame
                        && (!flush || stream.flushed == Some(LINK_HEADER_LENGTH))
                }
            }
        }

        /// Run a case on its own runtime under the [`watchdog`], returning its result to proptest
        ///
        /// The cases poll with a no-op waker, so a call that loops forever inside one poll never
        /// yields; the watchdog then aborts the process rather than letting the test hang. The
        /// case runs unconstrained, so tokio's cooperative budget can't stall the duplex, which
        /// the case polls many times without yielding.
        fn guarded(case: impl FnOnce() -> Result<(), TestCaseError>) -> Result<(), TestCaseError> {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .build()
                .map_err(|err| TestCaseError::fail(err.to_string()))?;
            runtime.block_on(async {
                let mut result = Ok(());
                watchdog(tokio::task::unconstrained(async { result = case() })).await;
                result
            })
        }

        /// bytes a write accepts, weighted toward stalls, single bytes and the frame's length
        fn capacity() -> impl Strategy<Value = usize> {
            prop_oneof![
                2 => Just(0),
                3 => Just(1),
                3 => 2usize..9,
                // around the 10-byte frame
                2 => prop::sample::select(vec![9usize, 10, 11]),
                1 => 12usize..64,
            ]
        }

        /// how many bytes each write accepts, mostly stalling after a write that made progress
        fn writes() -> impl Strategy<Value = VecDeque<usize>> {
            prop::collection::vec((capacity(), prop::bool::weighted(0.6)), 0..16).prop_map(|x| {
                x.into_iter()
                    .flat_map(|(capacity, stall)| [Some(capacity), stall.then_some(0)])
                    .flatten()
                    .collect()
            })
        }

        /// how many times a call is polled before it's dropped, mostly once
        fn polls() -> impl Strategy<Value = usize> {
            prop_oneof![
                1 => Just(0),
                4 => Just(1),
                2 => 2usize..=4,
            ]
        }

        fn resume_after_cancellations(
            frame: Frame,
            flush: bool,
            writes: VecDeque<usize>,
            flushes: Vec<bool>,
            attempts: Vec<usize>,
        ) -> Result<(), TestCaseError> {
            let mut stream = ScriptedStream {
                writes,
                flushes: flushes.into(),
                ..Default::default()
            };
            let mut reply = PendingReply::Write {
                frame,
                addr: PhysAddr::NONE,
                progress: WriteProgress::default(),
            };
            for polls in attempts {
                let mut finished = false;
                {
                    let mut write = pin!(reply.write_to(&mut stream, flush));
                    for _ in 0..polls {
                        if let Poll::Ready(result) = poll_once(write.as_mut()) {
                            prop_assert!(result.is_ok());
                            finished = true;
                            break;
                        }
                    }
                }
                prop_assert!(
                    consistent(reply, frame, &stream, flush),
                    "{:?} {:?} {:?}",
                    reply,
                    stream.received,
                    stream.flushed
                );
                if finished {
                    prop_assert_eq!(reply, PendingReply::None);
                }
            }

            // once the stream stops stalling, the rest of the reply goes out
            stream.writes.clear();
            stream.flushes.clear();
            let result = {
                let mut write = pin!(reply.write_to(&mut stream, flush));
                (0..3).find_map(|_| match poll_once(write.as_mut()) {
                    Poll::Ready(result) => Some(result.is_ok()),
                    Poll::Pending => None,
                })
            };
            prop_assert_eq!(result, Some(true));
            prop_assert_eq!(stream.received.as_slice(), &frame[..]);
            prop_assert_eq!(reply, PendingReply::None);
            prop_assert!(consistent(reply, frame, &stream, flush));
            Ok(())
        }

        proptest! {
            #![proptest_config(crate::util::test_support::proptest_config(256))]

            /// Writing a reply to a stream that takes it in arbitrary parts, with each call
            /// cancelled after an arbitrary number of polls, sends every byte once and in order,
            /// and a stream that needs it is flushed after the last byte
            #[test]
            fn a_reply_resumes_where_a_cancelled_write_stopped(
                frame in any::<Frame>(),
                flush in any::<bool>(),
                writes in writes(),
                flushes in prop::collection::vec(prop::bool::weighted(0.3), 0..6),
                attempts in prop::collection::vec(polls(), 0..12),
            ) {
                guarded(|| resume_after_cancellations(frame, flush, writes, flushes, attempts))?;
            }
        }

        #[derive(Copy, Clone, Debug)]
        enum Step {
            /// poll `finish_reply` this many times, then drop it
            Attempt(usize),
            /// the peer reads up to this many bytes
            Drain(usize),
        }

        fn step() -> impl Strategy<Value = Step> {
            prop_oneof![
                (0usize..=3).prop_map(Step::Attempt),
                (1usize..=12).prop_map(Step::Drain),
            ]
        }

        /// read up to `max` bytes the peer has been sent, without waiting
        fn drain(peer: &mut DuplexStream, max: usize, received: &mut Vec<u8>) {
            let mut buffer = [0; 16];
            let mut buf = ReadBuf::new(&mut buffer[..max.min(16)]);
            let poll = Pin::new(peer).poll_read(&mut Context::from_waker(Waker::noop()), &mut buf);
            if let Poll::Ready(Ok(())) = poll {
                received.extend_from_slice(buf.filled());
            }
        }

        fn write_after_cancellations(
            capacity: usize,
            frame: Frame,
            steps: Vec<Step>,
            data: Vec<u8>,
        ) -> Result<(), TestCaseError> {
            let (local, mut peer) = tokio::io::duplex(capacity);
            let mut phys = PhysLayer::duplex(local);
            prop_assert!(phys
                .queue_reply(frame, PhysAddr::NONE, PhysDecodeLevel::Nothing)
                .is_ok());

            let mut received = Vec::new();
            for step in steps {
                match step {
                    Step::Attempt(polls) => {
                        let mut finish = pin!(phys.finish_reply());
                        for _ in 0..polls {
                            if let Poll::Ready(result) = poll_once(finish.as_mut()) {
                                prop_assert!(result.is_ok());
                                break;
                            }
                        }
                    }
                    Step::Drain(max) => drain(&mut peer, max, &mut received),
                }
                prop_assert!(frame.starts_with(&received), "{:?}", received);
            }

            {
                // each stalled poll is followed by a read that frees room
                let mut write = pin!(phys.write(&data, PhysAddr::NONE, PhysDecodeLevel::Nothing));
                let mut finished = false;
                for _ in 0..64 {
                    if let Poll::Ready(result) = poll_once(write.as_mut()) {
                        prop_assert!(result.is_ok());
                        finished = true;
                        break;
                    }
                    drain(&mut peer, 16, &mut received);
                }
                prop_assert!(finished);
            }
            for _ in 0..2 {
                drain(&mut peer, 16, &mut received);
            }

            prop_assert_eq!(received, [&frame[..], &data[..]].concat());
            prop_assert_eq!(phys.reply, PendingReply::None);
            Ok(())
        }

        proptest! {
            #![proptest_config(crate::util::test_support::proptest_config(128))]

            /// However often finishing a reply to a stream with little room is cancelled, a
            /// following write sends the rest of the reply before its own data
            #[test]
            fn a_write_follows_the_whole_reply(
                capacity in 1usize..=12,
                frame in any::<Frame>(),
                steps in prop::collection::vec(step(), 0..16),
                data in prop::collection::vec(any::<u8>(), 1..=20),
            ) {
                guarded(|| write_after_cancellations(capacity, frame, steps, data))?;
            }
        }

        /// The consistency check rejects a reply that lost track of bytes it wrote, wrote bytes
        /// twice or skipped a flush
        #[test]
        fn consistency_rejects_lost_repeated_and_unflushed_bytes() {
            let frame = OUTSTATION_REPLY;
            let stream = |received: &[u8], flushed| ScriptedStream {
                received: received.to_vec(),
                flushed,
                ..Default::default()
            };
            let written = |written| PendingReply::Write {
                frame,
                addr: PhysAddr::NONE,
                progress: WriteProgress(written),
            };

            let repeated = [&frame[..4], &frame[..4]].concat();
            let none = PendingReply::None;
            // every byte written, the flush pending
            let flush = written(10);
            // (reply, bytes received, received when last flushed, must flush, consistent)
            let cases = [
                (written(4), &frame[..4], None, false, true),
                // resuming would skip or repeat bytes
                (written(4), &frame[..8], None, false, false),
                (written(8), &frame[..4], None, false, false),
                (written(8), &repeated[..], None, false, false),
                // a stream that needs flushing gets a flush after the last byte
                (none, &frame[..], None, false, true),
                (none, &frame[..], None, true, false),
                (none, &frame[..], Some(8), true, false),
                (none, &frame[..], Some(10), true, true),
                (flush, &frame[..], None, false, false),
                (flush, &frame[..8], None, true, false),
            ];
            for (reply, received, flushed, must_flush, expected) in cases {
                assert_eq!(
                    consistent(reply, frame, &stream(received, flushed), must_flush),
                    expected,
                    "{reply:?} {received:?} {flushed:?} {must_flush}"
                );
            }
        }
    }
}

#[cfg(test)]
#[cfg(feature = "enable-tls")]
mod tls_tests {
    use super::{
        write_all_and_flush, PendingReply, PhysAddr, PhysDecodeLevel, PhysIo, Socket,
        WriteProgress, LINK_HEADER_LENGTH,
    };

    use std::future::Future;
    use std::pin::pin;
    use std::task::Poll;
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

    use crate::util::test_support::tls::bounded_duplex;
    use crate::util::test_support::{
        poll_once, ACK_FROM_OUTSTATION, MASTER_REPLY, OUTSTATION_REPLY,
    };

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

    #[tokio::test]
    async fn write_all_and_flush_completes_once_ciphertext_is_written() {
        let (mut client, mut server) = bounded_duplex().await;

        let mut received = [0; FRAME.len()];
        {
            let mut write = pin!(write_all_and_flush(&mut client, &FRAME));
            assert!(poll_once(write.as_mut()).is_pending());

            let (write_result, read_result) =
                with_timeout(async { tokio::join!(write, server.read_exact(&mut received)) }).await;
            write_result.unwrap();
            read_result.unwrap();
        }

        assert_eq!(received, FRAME);
        assert!(!client.get_ref().1.wants_write());
    }

    #[tokio::test]
    async fn write_all_and_flush_fails_if_peer_closes_before_flush() {
        let (mut client, server) = bounded_duplex().await;

        let mut write = pin!(write_all_and_flush(&mut client, &FRAME));
        assert!(poll_once(write.as_mut()).is_pending());

        drop(server);

        assert!(with_timeout(write).await.is_err());
    }

    #[tokio::test]
    async fn write_resumes_a_cancelled_flush() {
        let (mut client, mut server) = bounded_duplex().await;
        // ciphertext the server hasn't read fills the duplex
        assert!(matches!(
            poll_once(pin!(client.write_all(&FRAME))),
            Poll::Ready(Ok(()))
        ));

        let mut progress = WriteProgress::default();
        assert!(poll_once(pin!(progress.write(
            &mut client,
            &ACK_FROM_OUTSTATION,
            true
        )))
        .is_pending());
        // every byte written, the flush pending
        assert_eq!(progress, WriteProgress(10));

        let mut received = [0; FRAME.len() + LINK_HEADER_LENGTH];
        let (write_result, read_result) = with_timeout(async {
            tokio::join!(
                progress.write(&mut client, &ACK_FROM_OUTSTATION, true),
                server.read_exact(&mut received)
            )
        })
        .await;
        write_result.unwrap();
        read_result.unwrap();

        assert_eq!(
            received.as_slice(),
            [&FRAME[..], &ACK_FROM_OUTSTATION].concat()
        );
        assert_eq!(progress, WriteProgress::default());
        assert!(!client.get_ref().1.wants_write());

        // the flush didn't send the frame a second time
        let mut more = [0; 1];
        assert!(poll_once(pin!(server.read(&mut more))).is_pending());
    }

    #[tokio::test]
    async fn tls_over_a_duplex_flushes_replies_and_writes_through_the_phys_layer() {
        let (mut client, mut server) = bounded_duplex().await;
        // ciphertext the server hasn't read fills the duplex
        assert!(matches!(
            poll_once(pin!(client.write_all(&FRAME))),
            Poll::Ready(Ok(()))
        ));
        let mut phys = DuplexStream::into_tls_phys(tokio_rustls::TlsStream::from(client));
        assert!(matches!(phys.io(), PhysIo::TlsDuplex(_)));

        // the reply is accepted, but can't be flushed until the server reads
        phys.queue_reply(OUTSTATION_REPLY, PhysAddr::NONE, PhysDecodeLevel::Nothing)
            .unwrap();
        assert!(poll_once(pin!(phys.finish_reply())).is_pending());
        assert_eq!(
            phys.reply,
            PendingReply::Write {
                frame: OUTSTATION_REPLY,
                addr: PhysAddr::NONE,
                // every byte written, the flush pending
                progress: WriteProgress(10),
            }
        );

        let mut received = [0; FRAME.len() + LINK_HEADER_LENGTH];
        let (reply_result, read_result) = with_timeout(async {
            tokio::join!(phys.finish_reply(), server.read_exact(&mut received))
        })
        .await;
        reply_result.unwrap();
        read_result.unwrap();
        assert_eq!(
            received.as_slice(),
            [&FRAME[..], &OUTSTATION_REPLY].concat()
        );
        assert_eq!(phys.reply, PendingReply::None);

        // a write whose ciphertext doesn't fit completes once the server has read all of it
        let mut received = [0; FRAME.len()];
        let (write_result, read_result) = with_timeout(async {
            tokio::join!(
                phys.write(&FRAME, PhysAddr::NONE, PhysDecodeLevel::Nothing),
                server.read_exact(&mut received)
            )
        })
        .await;
        write_result.unwrap();
        read_result.unwrap();
        assert_eq!(received, FRAME);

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
