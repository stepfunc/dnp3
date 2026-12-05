// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::decode::{CoreDecodeLevel, DecodeLevel};
use crate::link::constant::LINK_HEADER_LENGTH;
use crate::link::error::{LinkFault, LogicError};
use crate::link::header::{FrameInfo, FrameType};
use crate::link::layer::{self, Layer, ReplyFrame};
use crate::link::parser::FramePayload;
use crate::link::{EndpointAddress, LinkConfig, LinkRole};
use crate::phys::{PhysAddr, PhysLayer};
use crate::transport::real::assembler::{Assembler, Discard};
use crate::transport::real::display::SegmentDisplay;
use crate::transport::real::header::Header;
use crate::transport::{LinkLayerMessage, LinkLayerMessageType, TransportData, TransportRead};
use crate::util::end::EndReason;

/// The link and transport layers' receive side: what [`Reader::step`] reads frames into, and
/// what they pass up
pub(crate) struct Reader {
    link: Layer,
    assembler: Assembler,
    pending_link_layer_message: Option<LinkLayerMessage>,
}

/// What the caller of [`Reader::step`] does next
pub(crate) enum Next<'a> {
    /// queue this link-layer reply, which is written before anything else
    Reply(ReplyFrame),
    /// a fragment or link-layer message is ready to be taken
    Input,
    /// read into this space, then report what was read to [`Reader::received`]
    Read(&'a mut [u8]),
    /// a malformed frame closes the session, or the read buffer is in a bad state
    Close(LinkFault),
}

/// What [`Reader::step`] reports, which [`Event::log`] logs
#[derive(Copy, Clone)]
pub(crate) enum Event<'a> {
    /// what the link layer reports
    Link(layer::Event<'a>),
    /// a segment was read
    Segment(Header, &'a [u8]),
    /// a data frame without a transport header was ignored
    NoTransportHeader,
    /// the assembler discarded a segment or the series in progress
    Discarded(Discard),
}

impl Event<'_> {
    pub(crate) fn log(self, level: CoreDecodeLevel) {
        match self {
            Self::Link(event) => event.log(level.link),
            Self::Segment(header, data) => {
                if level.transport.enabled() {
                    tracing::info!(
                        "TRANSPORT RX - {}",
                        SegmentDisplay::new(header, data, level.transport)
                    );
                }
            }
            Self::NoTransportHeader => tracing::warn!("received link data frame with no payload"),
            Self::Discarded(reason) => reason.log(),
        }
    }
}

/// How a [`Receiver`] reads: the link layer's configuration, and whether the transport's reads
/// return whole datagrams, which decides the space each read gets
#[derive(Copy, Clone, Debug)]
pub(crate) struct ReceiveConfig {
    link: LinkConfig,
    datagram_socket: bool,
}

impl ReceiveConfig {
    /// Read a stream, such as TCP, TLS or a serial port, with `link`
    pub(crate) const fn stream(link: LinkConfig) -> Self {
        Self {
            link,
            datagram_socket: false,
        }
    }

    /// Read a UDP socket, whose reads return whole datagrams, with `link`
    pub(crate) const fn udp(link: LinkConfig) -> Self {
        Self {
            link,
            datagram_socket: true,
        }
    }
}

/// The receive side of a full stack: the [`Reader`], and the link-layer reply that goes on the
/// wire before anything else
///
/// The reply goes to where the bytes the reader holds came from. Nothing is read while it waits,
/// so that can't change before it's written.
pub(crate) struct Receiver {
    reader: Reader,
    /// whether reads return whole datagrams, which decides the space [`Reader::step`] lends
    datagram_socket: bool,
    reply: Option<[u8; LINK_HEADER_LENGTH]>,
}

/// What the caller of [`Receiver::step`] does next
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum ReceiveStep {
    /// write this link-layer reply to [`Receiver::source`], then call [`Receiver::reply_written`]
    Reply([u8; LINK_HEADER_LENGTH]),
    /// a fragment or link-layer message is ready for [`Receiver::pop`]
    Input,
    /// read into [`Receiver::space`], then report what was read to [`Receiver::received`]
    Read,
    /// a malformed frame closes the session, or the read buffer is in a bad state
    Close(LinkFault),
}

impl Receiver {
    pub(crate) fn new(
        config: ReceiveConfig,
        role: LinkRole,
        source: EndpointAddress,
        max_rx_buffer: usize,
    ) -> Self {
        Self {
            reader: Reader::new(config.link, role, source, max_rx_buffer),
            datagram_socket: config.datagram_socket,
            reply: None,
        }
    }

    /// Forget everything received on the connection, and the reply to it
    pub(crate) fn reset(&mut self) {
        self.reader.reset();
        self.reply = None;
    }

    /// Say what to do next, logging at `level` what the frames read so far hold
    ///
    /// A reply waiting to be written comes first, then a fragment or link-layer message ready to
    /// be taken, then the frames read so far, then a read.
    pub(crate) fn step_logged(&mut self, level: CoreDecodeLevel) -> ReceiveStep {
        self.step(|event| event.log(level))
    }

    /// [`Self::step_logged`], passing what to log to `log`
    pub(crate) fn step<L: FnMut(Event<'_>)>(&mut self, log: L) -> ReceiveStep {
        if let Some(reply) = self.reply {
            return ReceiveStep::Reply(reply);
        }
        match self.reader.step(self.datagram_socket, log) {
            Next::Reply(reply) => {
                self.reply = Some(reply.frame);
                ReceiveStep::Reply(reply.frame)
            }
            Next::Input => ReceiveStep::Input,
            Next::Read(_) => ReceiveStep::Read,
            Next::Close(fault) => ReceiveStep::Close(fault),
        }
    }

    /// The reply waiting to be written, if any
    pub(crate) fn reply(&self) -> Option<[u8; LINK_HEADER_LENGTH]> {
        self.reply
    }

    /// Where the bytes read so far came from, and so where a reply to them goes
    pub(crate) fn source(&self) -> PhysAddr {
        self.reader.source()
    }

    /// The whole reply was written
    pub(crate) fn reply_written(&mut self) {
        self.reply = None;
    }

    /// The space the last [`Self::step`] lent for a read
    pub(crate) fn space(&mut self) -> &mut [u8] {
        self.reader.space()
    }

    /// Record that `count` bytes from `source` were read into [`Self::space`]
    pub(crate) fn received(&mut self, count: usize, source: PhysAddr) -> Result<(), LogicError> {
        self.reader.received(count, source)
    }

    /// Take the fragment or link-layer message that is ready, if any
    pub(crate) fn pop(&mut self) -> Option<TransportData<'_>> {
        self.reader.pop()
    }
}

impl Reader {
    pub(crate) fn new(
        link_config: LinkConfig,
        role: LinkRole,
        source: EndpointAddress,
        max_rx_buffer: usize,
    ) -> Self {
        Self {
            link: Layer::new(link_config, max_rx_buffer, role, source),
            assembler: Assembler::new(max_rx_buffer),
            pending_link_layer_message: None,
        }
    }

    pub(crate) fn seed_link(&mut self, seed_data: &[u8]) -> Result<(), LinkFault> {
        self.link.seed(seed_data)
    }

    pub(super) fn peek(&self) -> Option<TransportData<'_>> {
        if let Some(msg) = self.pending_link_layer_message {
            return Some(TransportData::LinkLayerMessage(msg));
        }

        self.assembler.peek().map(TransportData::Fragment)
    }

    /// Process the frames read so far until a frame needs a reply or something is ready to be
    /// taken, passing what to log to `log`, and say what to do next
    ///
    /// Something already ready comes first, then the frames read so far, then a read. A frame is
    /// passed up before its reply is returned, so a caller cancelled while it writes the reply,
    /// which it does before taking anything, loses neither.
    pub(crate) fn step<L: FnMut(Event<'_>)>(
        &mut self,
        datagram_socket: bool,
        mut log: L,
    ) -> Next<'_> {
        // each frame's payload is passed up within this call, so the async read doesn't hold it
        // across its awaits
        let mut payload = FramePayload::new();
        while self.peek().is_none() {
            let frame = match self
                .link
                .next_frame(&mut payload, |event| log(Event::Link(event)))
            {
                Ok(Some(frame)) => frame,
                Ok(None) => {
                    return match self.link.read_space(datagram_socket) {
                        Ok(space) => Next::Read(space),
                        Err(err) => Next::Close(err.into()),
                    }
                }
                Err(err) => return Next::Close(err),
            };
            if let Some(info) = frame.info {
                self.pass_up(info, payload.get(), &mut log);
            }
            if let Some(reply) = frame.reply {
                return Next::Reply(reply);
            }
        }
        Next::Input
    }

    /// Record that `count` bytes from `source` were read into the space [`Self::step`] lent
    pub(crate) fn received(&mut self, count: usize, source: PhysAddr) -> Result<(), LogicError> {
        self.link.received(count, source)
    }

    /// The space the last [`Self::step`] lent for a read
    fn space(&mut self) -> &mut [u8] {
        self.link.space()
    }

    /// Where the bytes read so far came from
    fn source(&self) -> PhysAddr {
        self.link.source()
    }

    /// Assemble a frame's segment, or keep the link-layer message it carries
    fn pass_up<L: FnMut(Event<'_>)>(&mut self, info: FrameInfo, payload: &[u8], log: &mut L) {
        match info.frame_type {
            FrameType::Data => match payload {
                [transport, data @ ..] => {
                    let header = Header::from_u8(*transport);
                    log(Event::Segment(header, data));
                    self.assembler
                        .assemble(info, header, data, |reason| log(Event::Discarded(reason)));
                }
                [] => log(Event::NoTransportHeader),
            },
            FrameType::LinkStatusRequest => {
                self.pending_link_layer_message = Some(LinkLayerMessage {
                    source: info.source,
                    message: LinkLayerMessageType::LinkStatusRequest,
                });
            }
            FrameType::LinkStatusResponse => {
                self.pending_link_layer_message = Some(LinkLayerMessage {
                    source: info.source,
                    message: LinkLayerMessageType::LinkStatusResponse,
                });
            }
        }
    }
}

impl TransportRead for Reader {
    fn reset(&mut self) {
        self.assembler.reset();
        self.link.reset();
        self.pending_link_layer_message = None;
    }

    fn pop(&mut self) -> Option<TransportData<'_>> {
        if let Some(msg) = self.pending_link_layer_message.take() {
            return Some(TransportData::LinkLayerMessage(msg));
        }

        self.assembler.pop().map(TransportData::Fragment)
    }

    async fn read(&mut self, io: &mut PhysLayer, level: DecodeLevel) -> Result<(), EndReason> {
        loop {
            // the reply to the last frame goes out before what that frame carried is returned
            io.finish_reply().await?;
            match self.step(io.is_datagram_socket(), |event| event.log(level.into())) {
                Next::Reply(reply) => io
                    .queue_reply(reply.frame, reply.destination, level.physical)
                    .map_err(LinkFault::from)?,
                Next::Input => return Ok(()),
                Next::Read(space) => {
                    let (count, source) = io.read(space, level.physical).await?;
                    self.received(count, source).map_err(LinkFault::from)?;
                }
                Next::Close(err) => return Err(err.into()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::net::UdpSocket;

    use super::*;
    use crate::link::constant::{MAX_APP_BYTES_PER_FRAME, MAX_LINK_FRAME_LENGTH};
    use crate::link::test_data::{self, data_frame};
    use crate::link::LinkErrorMode;
    use crate::phys::udp::UdpLayer;
    use crate::transport::real::test_support::*;
    use crate::util::test_support::watchdog;

    #[tokio::test(start_paused = true)]
    async fn returns_a_fragment_assembled_from_several_segments() {
        let mut h = Harness::new(outstation(false));
        h.queue(&[
            segment(true, false, 0, &[1, 2]),
            segment(false, true, 1, &[3]),
        ]);
        assert!(h.read().await);
        assert_eq!(h.pop(), Some(Item::Fragment(vec![1, 2, 3])));
    }

    #[tokio::test(start_paused = true)]
    async fn read_returns_at_once_while_a_fragment_is_pending() {
        let mut h = Harness::new(outstation(false));
        h.queue(&[segment(true, true, 0, &[1]), segment(true, true, 1, &[2])]);
        assert!(h.read().await);
        assert!(h.read().await);
        assert_eq!(h.pop(), Some(Item::Fragment(vec![1])));
        assert!(h.read().await);
        assert_eq!(h.pop(), Some(Item::Fragment(vec![2])));
    }

    #[tokio::test(start_paused = true)]
    async fn read_returns_at_once_while_a_link_layer_message_is_pending() {
        let mut h = Harness::new(outstation(false));
        h.queue(&[link_status_request()]);
        assert!(h.read().await);
        assert_eq!(h.peek(), Some(Item::LinkStatusRequest(MASTER)));
        // nothing more to read, so a read that doesn't return at once times out
        assert!(h.read().await);
        assert_eq!(h.pop(), Some(Item::LinkStatusRequest(MASTER)));
        assert_eq!(h.pop(), None);
    }

    #[tokio::test(start_paused = true)]
    async fn pending_link_layer_message_is_not_overwritten_by_the_next() {
        let mut h = Harness::new(outstation(false));
        // a link status response with DIR set, as if from the master
        let link_status = header_only(true, LINK_STATUS, OUTSTATION.wrap(), MASTER);
        h.queue(&[link_status_request(), link_status]);
        assert!(h.read().await);
        assert!(h.read().await);
        assert_eq!(h.pop(), Some(Item::LinkStatusRequest(MASTER)));
        assert!(h.read().await);
        assert_eq!(h.pop(), Some(Item::LinkStatusResponse(MASTER)));
    }

    #[tokio::test(start_paused = true)]
    async fn link_layer_message_during_assembly_leaves_the_series() {
        let mut h = Harness::new(outstation(false));
        h.queue(&[
            segment(true, false, 0, &[1]),
            link_status_request(),
            segment(false, true, 1, &[2]),
        ]);
        assert!(h.read().await);
        assert_eq!(h.pop(), Some(Item::LinkStatusRequest(MASTER)));
        assert!(h.read().await);
        assert_eq!(h.pop(), Some(Item::Fragment(vec![1, 2])));
    }

    #[tokio::test(start_paused = true)]
    async fn reset_discards_pending_input() {
        let mut h = Harness::new(outstation(false));
        h.queue(&[segment(true, false, 0, &[1]), link_status_request()]);
        assert!(h.read().await);
        h.reader.reset();
        assert_eq!(h.pop(), None);
        h.queue(&[segment(false, true, 1, &[2]), segment(true, true, 2, &[3])]);
        assert!(h.read().await);
        assert_eq!(h.pop(), Some(Item::Fragment(vec![3])));
    }

    #[tokio::test(start_paused = true)]
    async fn data_frame_without_a_transport_header_is_ignored() {
        let mut h = Harness::new(outstation(false));
        let frames = [
            segment(true, false, 0, &[1]),
            header_only(true, UNCONFIRMED_USER_DATA, OUTSTATION.wrap(), MASTER),
            segment(false, true, 1, &[2]),
        ];
        assert_eq!(h.deliver(&frames).await, Some(Item::Fragment(vec![1, 2])));
        assert!(h.writes().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn confirmed_data_frame_without_a_transport_header_is_acknowledged_and_ignored() {
        let mut h = Harness::new(outstation(false));
        let frames = [
            header_only(true, RESET_LINK_STATES, OUTSTATION.wrap(), MASTER),
            segment(true, false, 0, &[1]),
            header_only(true, CONFIRMED_USER_DATA_FCB, OUTSTATION.wrap(), MASTER),
            segment(false, true, 1, &[2]),
        ];
        assert_eq!(h.deliver(&frames).await, Some(Item::Fragment(vec![1, 2])));
        let ack = header_only(false, ACK, MASTER.wrap(), OUTSTATION);
        assert_eq!(h.writes(), [ack.clone(), ack]);
    }

    /// A UDP socket reads into the space a datagram socket gets, whatever its parser. The second
    /// datagram here is a full-size one after part of a frame, which the space a stream gets
    /// would be a byte short of, truncating it.
    #[tokio::test]
    async fn udp_socket_with_a_stream_parser_reads_full_size_datagrams_that_end_in_part_of_a_frame()
    {
        watchdog(async {
            let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let local = socket.local_addr().unwrap();
            let mut io = PhysLayer::udp(UdpLayer::bound(socket));
            let sender = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let first_data = [0xAA; MAX_APP_BYTES_PER_FRAME];
            let second_data = [0xBB; MAX_APP_BYTES_PER_FRAME];
            let first = segment(true, true, 0, &first_data);
            let second = segment(true, true, 1, &second_data);
            let (first_start, first_end) = first.split_at_checked(283).unwrap();
            let (second_start, second_end) = second.split_at_checked(283).unwrap();
            // the outstation ignores the ACKs; the first one is what leaves the stream space short
            let datagrams = [
                [test_data::ACK.bytes, first_start].concat(),
                [first_end, second_start].concat(),
                [second_end, test_data::ACK.bytes].concat(),
            ];
            assert_eq!(datagrams[1].len(), MAX_LINK_FRAME_LENGTH);
            for datagram in datagrams {
                sender.send_to(&datagram, local).await.unwrap();
            }

            // the smallest fragment size, which one frame carries
            let mut reader = Reader::new(
                LinkConfig::stream(LinkErrorMode::Discard),
                LinkRole::Outstation {
                    self_address: false,
                },
                OUTSTATION,
                MAX_APP_BYTES_PER_FRAME,
            );
            assert!(read(&mut reader, &mut io).await);
            assert_eq!(
                reader.pop().map(Item::from),
                Some(Item::Fragment(first_data.to_vec()))
            );
            assert!(read(&mut reader, &mut io).await);
            assert_eq!(
                reader.pop().map(Item::from),
                Some(Item::Fragment(second_data.to_vec()))
            );
        })
        .await;
    }

    /// reads dropped while the link layer's reply is waiting on the peer
    mod cancel {
        use std::pin::pin;

        use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

        use super::*;
        use crate::decode::PhysDecodeLevel;
        use crate::phys::{PhysAddr, WriteProgress};
        use crate::util::test_support::poll_once;

        const FRAGMENT: [u8; 1] = [0xAA];

        fn reset_link_states() -> Vec<u8> {
            header_only(true, RESET_LINK_STATES, OUTSTATION.wrap(), MASTER)
        }

        fn confirmed(fcb: bool) -> Vec<u8> {
            let mut header = link_header(true, CONFIRMED_USER_DATA, OUTSTATION.wrap(), MASTER);
            header.control.fcb = fcb;
            data_frame(header, test_data::segment(true, true, 0), &FRAGMENT)
        }

        fn reply(control: u8) -> Vec<u8> {
            header_only(false, control, MASTER.wrap(), OUTSTATION)
        }

        fn ack() -> Vec<u8> {
            reply(ACK)
        }

        /// an outstation reader whose writes wait once `capacity` bytes are unread by the peer
        struct Duplex {
            reader: Reader,
            io: PhysLayer,
            peer: DuplexStream,
        }

        impl Duplex {
            fn new(capacity: usize) -> Self {
                let (io, peer) = tokio::io::duplex(capacity);
                Self {
                    reader: Reader::new(
                        LinkConfig::test(),
                        LinkRole::Outstation {
                            self_address: false,
                        },
                        OUTSTATION,
                        2048,
                    ),
                    io: PhysLayer::duplex(io),
                    peer,
                }
            }

            async fn send(&mut self, frame: &[u8]) {
                self.peer.write_all(frame).await.unwrap();
            }

            /// poll a read once and drop it, returning true if it was still pending
            fn read_and_cancel(&mut self) -> bool {
                poll_once(pin!(self.reader.read(&mut self.io, DecodeLevel::nothing()))).is_pending()
            }

            /// true if `read` completed instead of waiting for more data
            async fn read(&mut self) -> bool {
                read(&mut self.reader, &mut self.io).await
            }

            /// the next `len` bytes the reader wrote
            async fn received(&mut self, len: usize) -> Vec<u8> {
                let mut bytes = vec![0; len];
                self.peer.read_exact(&mut bytes).await.unwrap();
                bytes
            }

            fn nothing_more_received(&mut self) -> bool {
                let mut byte = [0];
                poll_once(pin!(self.peer.read(&mut byte))).is_pending()
            }

            fn pop(&mut self) -> Option<Item> {
                self.reader.pop().map(Item::from)
            }

            /// reset the link with `resets` frames, whose ACKs the peer leaves unread, then
            /// cancel the read of confirmed user data while its ACK is waiting on the peer
            async fn cancel_ack(capacity: usize, resets: usize) -> Self {
                let mut h = Self::new(capacity);
                for _ in 0..resets {
                    h.send(&reset_link_states()).await;
                    assert!(h.read_and_cancel());
                }
                h.send(&confirmed(true)).await;
                assert!(h.read_and_cancel());
                h
            }
        }

        /// the peer's buffer holds `capacity` bytes, which the reader fills with `resets` ACKs and
        /// what fits of the ACK to the confirmed user data
        async fn fragment_is_delivered_once_after_cancelling_its_ack(
            capacity: usize,
            resets: usize,
        ) {
            let mut h = Duplex::cancel_ack(capacity, resets).await;
            let acks = ack().repeat(resets.saturating_add(1));
            let (full, rest) = acks.split_at_checked(capacity).unwrap();

            assert_eq!(h.received(full.len()).await, full);
            assert!(h.read().await);
            assert_eq!(h.received(rest.len()).await, rest);
            assert!(h.nothing_more_received());
            assert_eq!(h.pop(), Some(Item::Fragment(FRAGMENT.to_vec())));
            assert_eq!(h.pop(), None);
        }

        #[tokio::test(start_paused = true)]
        async fn fragment_is_delivered_once_after_cancelling_an_ack_with_nothing_written() {
            fragment_is_delivered_once_after_cancelling_its_ack(20, 2).await;
        }

        #[tokio::test(start_paused = true)]
        async fn fragment_is_delivered_once_after_cancelling_a_partly_written_ack() {
            fragment_is_delivered_once_after_cancelling_its_ack(15, 1).await;
        }

        #[tokio::test(start_paused = true)]
        async fn repeat_of_a_frame_whose_ack_was_cancelled_is_acked_without_redelivery() {
            let mut h = Duplex::cancel_ack(15, 1).await;
            // the master times out waiting for the ACK and repeats the frame
            h.send(&confirmed(true)).await;
            let acks = ack().repeat(3);
            let (full, rest) = acks.split_at_checked(15).unwrap();

            assert_eq!(h.received(full.len()).await, full);
            assert!(h.read().await);
            assert_eq!(h.pop(), Some(Item::Fragment(FRAGMENT.to_vec())));
            assert!(!h.read().await);
            assert_eq!(h.received(rest.len()).await, rest);
            assert!(h.nothing_more_received());
            assert_eq!(h.pop(), None);
        }

        #[tokio::test(start_paused = true)]
        async fn link_status_request_is_delivered_once_after_cancelling_its_reply() {
            let mut h = Duplex::new(10);
            h.send(&reset_link_states()).await;
            assert!(h.read_and_cancel());
            h.send(&link_status_request()).await;
            assert!(h.read_and_cancel());

            assert_eq!(h.received(10).await, ack());
            assert!(h.read().await);
            assert_eq!(h.received(10).await, reply(LINK_STATUS));
            assert!(h.nothing_more_received());
            assert_eq!(h.pop(), Some(Item::LinkStatusRequest(MASTER)));
            assert_eq!(h.pop(), None);
        }

        // catches a reply a dropped read left that finishing doesn't complete, which would put
        // the frame the master writes after it in the middle of the reply
        #[tokio::test(start_paused = true)]
        async fn a_frame_written_after_finishing_a_cancelled_reply_follows_it() {
            let mut h = Duplex::cancel_ack(15, 1).await;
            let acks = ack().repeat(2);
            let (full, rest) = acks.split_at_checked(15).unwrap();
            assert_eq!(h.received(full.len()).await, full);

            let response = data_frame(
                crate::link::header::Header::unconfirmed_user_data(
                    false,
                    MASTER.wrap(),
                    OUTSTATION.wrap(),
                ),
                test_data::segment(true, true, 0),
                &FRAGMENT,
            );
            let expected = [rest, &response].concat();
            let mut received = vec![0; expected.len()];
            let mut progress = WriteProgress::default();
            let (written, read) = tokio::time::timeout(Duration::from_secs(1), async {
                tokio::join!(
                    // as the master writes a transmission
                    async {
                        h.io.finish_reply().await?;
                        h.io.write_frame(
                            &response,
                            PhysAddr::NONE,
                            &mut progress,
                            PhysDecodeLevel::Nothing,
                        )
                        .await
                    },
                    h.peer.read_exact(&mut received)
                )
            })
            .await
            .unwrap();
            written.unwrap();
            read.unwrap();

            assert_eq!(received, expected);
            assert!(h.nothing_more_received());
            assert!(h.read().await);
            assert_eq!(h.pop(), Some(Item::Fragment(FRAGMENT.to_vec())));
        }
    }
}
