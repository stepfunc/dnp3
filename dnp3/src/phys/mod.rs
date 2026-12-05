// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Physical I/O and datagram handling.

mod addr;
pub(crate) mod udp;

pub(crate) use addr::PhysAddr;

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

/// A physical layer
pub(crate) struct PhysLayer {
    io: PhysIo,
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
        Self { io }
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
    /// starts, so once however often a call is dropped and made again.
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
mod write_tests {
    use super::{PhysAddr, PhysDecodeLevel, PhysLayer, WriteProgress};

    use std::io::ErrorKind;
    use std::pin::{pin, Pin};
    use std::task::{Context, Poll};

    use tokio::io::AsyncReadExt;

    use crate::util::test_support::{
        poll_once, watchdog, WallClockBound, OUTSTATION_REPLY, OUTSTATION_REQUEST,
    };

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

    /// Writing a frame to a stream that takes it in arbitrary parts and stalls writes and
    /// flushes, with each call dropped after an arbitrary number of polls, sends every byte once
    /// and in order, and a stream that needs it is flushed after the last byte
    ///
    /// The oracle is independent: after every call, the stream holds exactly the bytes the
    /// progress counts as written (`consistent`, itself checked by
    /// `consistency_rejects_lost_repeated_and_unflushed_bytes`).
    ///
    /// It draws any frame of a link header's length, whether the stream must be flushed, writes
    /// that accept nothing, one byte, a few, about the frame's length or more, mostly stalling
    /// after progress, up to 5 flushes that mostly stall, and up to 11 calls, each polled up to 4
    /// times and mostly once. It is built to reach a call dropped before any byte, in the middle
    /// of the frame and while flushing, and a flush resumed by the last call, which
    /// `write_resumes_a_cancelled_flush` also pins over TLS. Datagrams, which carry a physical
    /// address, aren't generated. Each case runs under the watchdog, since a call that loops
    /// forever inside one poll would otherwise hang the test.
    mod properties {
        use super::*;
        use crate::link::constant::LINK_HEADER_LENGTH;

        use std::collections::VecDeque;

        use proptest::prelude::*;
        use tokio::io::AsyncWrite;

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

        /// Whether the progress of a write that hasn't completed, or `None` once it has, agrees
        /// with what the stream received: the stream holds exactly the bytes the progress counts
        /// as written, in order and once each, and a write to a stream that must be flushed
        /// doesn't complete until a flush follows its last byte
        fn consistent(
            progress: Option<WriteProgress>,
            frame: Frame,
            stream: &ScriptedStream,
            flush: bool,
        ) -> bool {
            match progress {
                // with every byte written, only a stream that must be flushed is still waiting
                Some(progress) => {
                    let written = progress.written();
                    frame.get(..written) == Some(stream.received.as_slice())
                        && (written < LINK_HEADER_LENGTH || flush)
                }
                None => {
                    stream.received == frame
                        && (!flush || stream.flushed == Some(LINK_HEADER_LENGTH))
                }
            }
        }

        /// Run a case on its own runtime under the [`watchdog`], returning its result to proptest
        ///
        /// The cases poll with a no-op waker, so a call that loops forever inside one poll never
        /// yields; the watchdog then aborts the process rather than letting the test hang. The
        /// case runs unconstrained, so tokio's cooperative budget can't stall it.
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
            // `None` once the write completes
            let mut progress = Some(WriteProgress::default());
            for polls in attempts {
                if let Some(mut current) = progress {
                    let mut finished = false;
                    {
                        let mut write = pin!(current.write(&mut stream, &frame, flush));
                        for _ in 0..polls {
                            if let Poll::Ready(result) = poll_once(write.as_mut()) {
                                prop_assert!(result.is_ok());
                                finished = true;
                                break;
                            }
                        }
                    }
                    if finished {
                        prop_assert_eq!(current, WriteProgress::default());
                    }
                    progress = (!finished).then_some(current);
                }
                prop_assert!(
                    consistent(progress, frame, &stream, flush),
                    "{:?} {:?} {:?}",
                    progress,
                    stream.received,
                    stream.flushed
                );
            }

            // once the stream stops stalling, the rest of the frame goes out
            stream.writes.clear();
            stream.flushes.clear();
            if let Some(mut current) = progress {
                let result = {
                    let mut write = pin!(current.write(&mut stream, &frame, flush));
                    (0..3).find_map(|_| match poll_once(write.as_mut()) {
                        Poll::Ready(result) => Some(result.is_ok()),
                        Poll::Pending => None,
                    })
                };
                prop_assert_eq!(result, Some(true));
                prop_assert_eq!(current, WriteProgress::default());
            }
            prop_assert_eq!(stream.received.as_slice(), &frame[..]);
            prop_assert!(consistent(None, frame, &stream, flush));
            Ok(())
        }

        proptest! {
            #![proptest_config(crate::util::test_support::proptest_config(256))]

            /// Writing a frame to a stream that takes it in arbitrary parts, with each call
            /// cancelled after an arbitrary number of polls, sends every byte once and in order,
            /// and a stream that needs it is flushed after the last byte
            #[test]
            fn a_write_resumes_where_a_cancelled_write_stopped(
                frame in any::<Frame>(),
                flush in any::<bool>(),
                writes in writes(),
                flushes in prop::collection::vec(prop::bool::weighted(0.3), 0..6),
                attempts in prop::collection::vec(polls(), 0..12),
            ) {
                guarded(|| resume_after_cancellations(frame, flush, writes, flushes, attempts))?;
            }
        }

        /// The consistency check rejects progress that lost track of bytes it wrote, wrote bytes
        /// twice or skipped a flush
        #[test]
        fn consistency_rejects_lost_repeated_and_unflushed_bytes() {
            let frame = OUTSTATION_REPLY;
            let stream = |received: &[u8], flushed| ScriptedStream {
                received: received.to_vec(),
                flushed,
                ..Default::default()
            };
            let written = |written| Some(WriteProgress(written));

            let repeated = [&frame[..4], &frame[..4]].concat();
            // every byte written, the flush pending
            let flush = written(10);
            // (progress, bytes received, received when last flushed, must flush, consistent)
            let cases = [
                (written(4), &frame[..4], None, false, true),
                // resuming would skip or repeat bytes
                (written(4), &frame[..8], None, false, false),
                (written(8), &frame[..4], None, false, false),
                (written(8), &repeated[..], None, false, false),
                // a stream that needs flushing gets a flush after the last byte
                (None, &frame[..], None, false, true),
                (None, &frame[..], None, true, false),
                (None, &frame[..], Some(8), true, false),
                (None, &frame[..], Some(10), true, true),
                (flush, &frame[..], None, false, false),
                (flush, &frame[..8], None, true, false),
            ];
            for (progress, received, flushed, must_flush, expected) in cases {
                assert_eq!(
                    consistent(progress, frame, &stream(received, flushed), must_flush),
                    expected,
                    "{progress:?} {received:?} {flushed:?} {must_flush}"
                );
            }
        }
    }
}

#[cfg(test)]
#[cfg(feature = "enable-tls")]
mod tls_tests {
    use super::{PhysAddr, PhysDecodeLevel, PhysIo, Socket, WriteProgress};
    use crate::link::constant::LINK_HEADER_LENGTH;

    use std::future::Future;
    use std::pin::pin;
    use std::task::Poll;
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

    use crate::util::test_support::tls::bounded_duplex;
    use crate::util::test_support::{poll_once, ACK_FROM_OUTSTATION, MASTER_REPLY};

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
        let (mut client, server) = bounded_duplex().await;

        let mut progress = WriteProgress::default();
        let mut write = pin!(progress.write(&mut client, &FRAME, true));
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
    async fn tls_over_a_duplex_flushes_writes_through_the_phys_layer() {
        let (mut client, mut server) = bounded_duplex().await;
        // ciphertext the server hasn't read fills the duplex
        assert!(matches!(
            poll_once(pin!(client.write_all(&FRAME))),
            Poll::Ready(Ok(()))
        ));
        let mut phys = DuplexStream::into_tls_phys(tokio_rustls::TlsStream::from(client));
        assert!(matches!(phys.io(), PhysIo::TlsDuplex(_)));

        // a frame whose ciphertext doesn't fit completes once the server has read all of it
        let mut received = [0; 2 * FRAME.len()];
        let mut progress = WriteProgress::default();
        let (write_result, read_result) = with_timeout(async {
            tokio::join!(
                phys.write_frame(
                    &FRAME,
                    PhysAddr::NONE,
                    &mut progress,
                    PhysDecodeLevel::Nothing
                ),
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
