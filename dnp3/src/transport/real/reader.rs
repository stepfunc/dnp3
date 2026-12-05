// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::num::NonZeroU16;

use tracing::Span;

use crate::decode::CoreDecodeLevel;
use crate::link::constant::LINK_HEADER_LENGTH;
use crate::link::error::{LinkFault, LogicError};
use crate::link::header::{FrameInfo, FrameType};
use crate::link::layer::{self, Layer};
use crate::link::parser::FramePayload;
use crate::link::{EndpointAddress, LinkConfig, LinkRole};
use crate::phys::PhysAddr;
use crate::transport::real::assembler::{Assembler, Discard};
use crate::transport::real::display::SegmentDisplay;
use crate::transport::real::header::Header;
use crate::transport::real::writer::{Chunk, FrameFormatter, Transmission};
use crate::transport::{LinkLayerMessage, LinkLayerMessageType, Outbound, TransportData};
use crate::util::clock::Now;

/// What [`Receiver::step`] reports, which [`Event::log`] logs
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

/// The link and transport layers of a full stack, which both cores embed: what is received, the
/// link-layer reply that goes on the wire before anything else, the formatter of what is sent, and
/// the level they log at
pub(crate) struct Stack {
    receiver: Receiver,
    formatter: FrameFormatter,
    level: CoreDecodeLevel,
}

impl Stack {
    /// The stack of the endpoint at `local` in `role`, receiving as `config` says fragments of up to
    /// `max_rx_fragment` bytes, logging nothing until [`Self::set_level`]
    pub(crate) fn new(
        config: ReceiveConfig,
        role: LinkRole,
        local: EndpointAddress,
        max_rx_fragment: usize,
    ) -> Self {
        Self {
            receiver: Receiver::new(config, role, local, max_rx_fragment),
            formatter: FrameFormatter::new(role, local),
            level: CoreDecodeLevel::default(),
        }
    }

    /// Forget everything about the connection: what was received and the reply to it, and the
    /// transport sequence. A connection identified by the link `header` it received first starts
    /// over with it, as if it had been read
    pub(crate) fn reset(&mut self, header: Option<&[u8; LINK_HEADER_LENGTH]>) {
        self.receiver.reset(header);
        self.formatter.reset();
    }

    /// Log what is sent and received at `level` from now on
    pub(crate) fn set_level(&mut self, level: CoreDecodeLevel) {
        self.level = level;
    }

    /// The level [`Self::set_level`] last set
    pub(crate) fn level(&self) -> CoreDecodeLevel {
        self.level
    }

    /// The receive side
    pub(crate) fn receiver(&mut self) -> &mut Receiver {
        &mut self.receiver
    }

    /// What a staged transmission offers next: the link-layer reply, which goes on the wire first,
    /// before anything the transmission formats, numbers or logs, or else the next frame of
    /// `outbound`, from where `frames` says it got, formatted and logged
    pub(crate) fn offer(
        &mut self,
        frames: &mut Transmission,
        outbound: Outbound<'_>,
    ) -> Result<Offer, LinkFault> {
        if let Some(reply) = self.receiver.reply {
            return Ok(Offer::Reply(reply));
        }
        let len = self.formatter.prepare(frames, outbound, self.level)?;
        Ok(Offer::Frame {
            len,
            destination: outbound.destination().phys,
        })
    }

    /// The bytes `offer` offers, and where they go: a reply goes to where the bytes it answers
    /// came from
    pub(crate) fn bytes<'a>(&'a self, offer: &'a Offer) -> Chunk<'a> {
        match offer {
            Offer::Reply(frame) => Chunk {
                bytes: frame,
                destination: self.receiver.source(),
            },
            Offer::Frame { len, destination } => Chunk {
                bytes: self.formatter.bytes(*len),
                destination: *destination,
            },
        }
    }

    /// The reply [`Self::offer`] offered was written
    pub(crate) fn reply_written(&mut self) {
        self.receiver.reply_written();
    }

    /// The transport sequence number the next data frame takes
    #[cfg(test)]
    pub(crate) fn next_seq(&self) -> u8 {
        self.formatter.next_seq()
    }
}

/// What a core's transmit token offers
#[derive(Copy, Clone)]
pub(crate) enum Offer {
    /// the link-layer reply, ahead of the staged transmission
    Reply([u8; LINK_HEADER_LENGTH]),
    /// the next `len` bytes the formatter holds ready, for `destination`
    Frame {
        len: NonZeroU16,
        destination: PhysAddr,
    },
}

/// A core's token for the next bytes of a transmission to write
pub(crate) trait TransmitToken: Sized {
    /// The bytes to write, and where to: the same on every call until [`Self::next`]
    fn bytes(&self) -> Chunk<'_>;

    /// All of the bytes were written at `now`: the token for the transmission's next bytes, or
    /// `None` once it has no more
    fn next(self, now: Now) -> Option<Self>;
}

/// A core's token for input from the read arm, which borrows the core: the [`Wait`], [`Reply`]
/// and [`Read`] tokens of the read arm wrap it, and it comes out of the read arm when the stack
/// has input for the core
pub(crate) trait ReadInput {
    /// The core's stack, and the span its diagnostics log in
    fn parts(&mut self) -> (&mut Stack, &Span);

    /// Whether the core processes what is read. Bytes read while it doesn't are discarded unparsed
    fn online(&self) -> bool;
}

/// Borrow token for the read arm: the driver steps it until it has input for the core.
///
/// Dropping it, or any token a step returns, loses nothing: a link-layer reply keeps its place,
/// ready input stays ready, and the bytes read so far stay buffered.
#[must_use]
pub(crate) struct Wait<I>(I);

impl<I: ReadInput> Wait<I> {
    /// The read arm of the core `input` borrows
    pub(crate) fn new(input: I) -> Self {
        Self(input)
    }

    /// What the read arm does next: write a link-layer reply, then hand over input that is ready,
    /// then process the frames read so far, which may need a reply or complete an input, and read
    /// once none remain. While the core doesn't process input, it only reads.
    pub(crate) fn step(self) -> ReadStep<I> {
        let Self(mut input) = self;
        let online = input.online();
        let (stack, span) = input.parts();
        let level = stack.level;
        let step = if online {
            span.in_scope(|| stack.receiver.step_logged(level))
        } else {
            stack.receiver.prepare_read()
        };
        match step {
            ReceiveStep::Reply(frame) => ReadStep::Reply(Reply { input, frame }),
            ReceiveStep::Input => ReadStep::Input(input),
            ReceiveStep::Read => ReadStep::Read(Read(input)),
            ReceiveStep::Close(fault) => ReadStep::Close(fault),
        }
    }
}

/// What [`Wait::step`] says the read arm does next
#[must_use]
pub(crate) enum ReadStep<I> {
    /// write a link-layer reply
    Reply(Reply<I>),
    /// read more bytes
    Read(Read<I>),
    /// a fragment or link-layer message is ready for the core
    Input(I),
    /// a malformed frame ends the session
    Close(LinkFault),
}

/// Borrow token for a link-layer reply to write
#[must_use]
pub(crate) struct Reply<I> {
    input: I,
    frame: [u8; LINK_HEADER_LENGTH],
}

impl<I: ReadInput> Reply<I> {
    /// The reply, and where it goes: where the bytes it answers came from, the same on every call
    /// until [`Self::written`]
    pub(crate) fn chunk(&mut self) -> Chunk<'_> {
        Chunk {
            bytes: &self.frame,
            destination: self.input.parts().0.receiver.source(),
        }
    }

    /// The whole reply was written
    pub(crate) fn written(self) -> Wait<I> {
        let Self { mut input, .. } = self;
        input.parts().0.receiver.reply_written();
        Wait(input)
    }
}

/// Borrow token for a read
#[must_use]
pub(crate) struct Read<I>(I);

impl<I: ReadInput> Read<I> {
    /// The space to read into
    pub(crate) fn space(&mut self) -> &mut [u8] {
        self.0.parts().0.receiver.space()
    }

    /// `count` bytes from `source` were read into [`Self::space`]. Reading nothing changes nothing,
    /// and a count larger than the space is logged and ignored, which a driver can't cause, so it
    /// doesn't end the session. While the core doesn't process input, the bytes are discarded,
    /// changing neither what the stack received nor where it came from.
    pub(crate) fn received(self, count: usize, source: PhysAddr) -> Wait<I> {
        let Self(mut input) = self;
        if input.online() {
            let (stack, span) = input.parts();
            if let Err(err) = stack.receiver.received(count, source) {
                span.in_scope(|| tracing::error!("ignoring a read of {count} bytes: {err}"));
            }
        }
        Wait(input)
    }
}

/// The link and transport layers' receive side, and the link-layer reply that goes on the wire
/// before anything else
///
/// The reply goes to where the bytes it answers came from. Nothing is read while it waits, so
/// that can't change before it's written, and no other reply can take its place.
pub(crate) struct Receiver {
    link: Layer,
    assembler: Assembler,
    pending_link_layer_message: Option<LinkLayerMessage>,
    /// whether reads return whole datagrams, which decides the space a read gets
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
        local: EndpointAddress,
        max_rx_fragment: usize,
    ) -> Self {
        Self {
            link: Layer::new(config.link, max_rx_fragment, role, local),
            assembler: Assembler::new(max_rx_fragment),
            pending_link_layer_message: None,
            datagram_socket: config.datagram_socket,
            reply: None,
        }
    }

    /// Forget everything received on the connection, and the reply to it, starting the bytes read
    /// over with `header` if there is one, as if it had been read
    pub(crate) fn reset(&mut self, header: Option<&[u8; LINK_HEADER_LENGTH]>) {
        self.assembler.reset();
        self.link.reset(header);
        self.pending_link_layer_message = None;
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
    ///
    /// A frame is passed up before its reply is returned, so a caller interrupted while it writes
    /// the reply, which it does before taking anything, loses neither.
    pub(crate) fn step<L: FnMut(Event<'_>)>(&mut self, mut log: L) -> ReceiveStep {
        if let Some(reply) = self.reply {
            return ReceiveStep::Reply(reply);
        }
        let mut payload = FramePayload::new();
        while !self.has_input() {
            let frame = match self
                .link
                .next_frame(&mut payload, |event| log(Event::Link(event)))
            {
                Ok(Some(frame)) => frame,
                Ok(None) => return self.prepare_read(),
                Err(err) => return ReceiveStep::Close(err),
            };
            if let Some(info) = frame.info {
                self.pass_up(info, payload.get(), &mut log);
            }
            if let Some(reply) = frame.reply {
                self.reply = Some(reply);
                return ReceiveStep::Reply(reply);
            }
        }
        ReceiveStep::Input
    }

    /// Prepare the space for the next read, which always has room for the largest supported read
    fn prepare_read(&mut self) -> ReceiveStep {
        match self.link.prepare_read(self.datagram_socket) {
            Ok(()) => ReceiveStep::Read,
            Err(err) => ReceiveStep::Close(err.into()),
        }
    }

    /// Where the bytes read so far came from, and so where a reply to them goes
    pub(crate) fn source(&self) -> PhysAddr {
        self.link.source()
    }

    /// The whole reply was written
    pub(crate) fn reply_written(&mut self) {
        self.reply = None;
    }

    /// The space the last [`Self::step`] prepared for a read
    pub(crate) fn space(&mut self) -> &mut [u8] {
        self.link.space()
    }

    /// Record that `count` bytes from `source` were read into [`Self::space`]
    ///
    /// Reading nothing changes nothing. A count larger than the space is rejected, leaving the
    /// unread bytes and their source as they were.
    pub(crate) fn received(&mut self, count: usize, source: PhysAddr) -> Result<(), LogicError> {
        self.link.received(count, source)
    }

    /// Take the fragment or link-layer message that is ready, if any
    pub(crate) fn pop(&mut self) -> Option<TransportData<'_>> {
        if let Some(msg) = self.pending_link_layer_message.take() {
            return Some(TransportData::LinkLayerMessage(msg));
        }

        self.assembler.pop().map(TransportData::Fragment)
    }

    /// The fragment or link-layer message that is ready, if any, without taking it
    #[cfg(test)]
    pub(crate) fn peek(&self) -> Option<TransportData<'_>> {
        if let Some(msg) = self.pending_link_layer_message {
            return Some(TransportData::LinkLayerMessage(msg));
        }

        self.assembler.peek().map(TransportData::Fragment)
    }

    fn has_input(&self) -> bool {
        self.pending_link_layer_message.is_some() || self.assembler.peek().is_some()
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::net::UdpSocket;

    use super::*;
    use crate::decode::PhysDecodeLevel;
    use crate::link::constant::{MAX_APP_BYTES_PER_FRAME, MAX_LINK_FRAME_LENGTH};
    use crate::link::test_data;
    use crate::link::LinkErrorMode;
    use crate::phys::udp::UdpLayer;
    use crate::phys::PhysLayer;
    use crate::transport::real::test_support::*;
    use crate::util::test_support::watchdog;

    #[test]
    fn returns_a_fragment_assembled_from_several_segments() {
        let mut h = Harness::new(outstation(false));
        h.queue(&[
            segment(true, false, 0, &[1, 2]),
            segment(false, true, 1, &[3]),
        ]);
        assert!(h.read());
        assert_eq!(h.pop(), Some(Item::Fragment(vec![1, 2, 3])));
    }

    #[test]
    fn read_returns_at_once_while_a_fragment_is_pending() {
        let mut h = Harness::new(outstation(false));
        h.queue(&[segment(true, true, 0, &[1]), segment(true, true, 1, &[2])]);
        assert!(h.read());
        assert!(h.read());
        assert_eq!(h.pop(), Some(Item::Fragment(vec![1])));
        assert!(h.read());
        assert_eq!(h.pop(), Some(Item::Fragment(vec![2])));
    }

    #[test]
    fn read_returns_at_once_while_a_link_layer_message_is_pending() {
        let mut h = Harness::new(outstation(false));
        h.queue(&[link_status_request()]);
        assert!(h.read());
        assert_eq!(h.peek(), Some(Item::LinkStatusRequest(MASTER)));
        // nothing more to read, so a read that doesn't return at once finds nothing
        assert!(h.read());
        assert_eq!(h.pop(), Some(Item::LinkStatusRequest(MASTER)));
        assert_eq!(h.pop(), None);
    }

    #[test]
    fn pending_link_layer_message_is_not_overwritten_by_the_next() {
        let mut h = Harness::new(outstation(false));
        // a link status response with DIR set, as if from the master
        let link_status = header_only(true, LINK_STATUS, OUTSTATION.wrap(), MASTER);
        h.queue(&[link_status_request(), link_status]);
        assert!(h.read());
        assert!(h.read());
        assert_eq!(h.pop(), Some(Item::LinkStatusRequest(MASTER)));
        assert!(h.read());
        assert_eq!(h.pop(), Some(Item::LinkStatusResponse(MASTER)));
    }

    #[test]
    fn link_layer_message_during_assembly_leaves_the_series() {
        let mut h = Harness::new(outstation(false));
        h.queue(&[
            segment(true, false, 0, &[1]),
            link_status_request(),
            segment(false, true, 1, &[2]),
        ]);
        assert!(h.read());
        assert_eq!(h.pop(), Some(Item::LinkStatusRequest(MASTER)));
        assert!(h.read());
        assert_eq!(h.pop(), Some(Item::Fragment(vec![1, 2])));
    }

    #[test]
    fn reset_discards_pending_input() {
        let mut h = Harness::new(outstation(false));
        h.queue(&[segment(true, false, 0, &[1]), link_status_request()]);
        assert!(h.read());
        h.receiver.reset(None);
        assert_eq!(h.pop(), None);
        h.queue(&[segment(false, true, 1, &[2]), segment(true, true, 2, &[3])]);
        assert!(h.read());
        assert_eq!(h.pop(), Some(Item::Fragment(vec![3])));
    }

    #[test]
    fn data_frame_without_a_transport_header_is_ignored() {
        let mut h = Harness::new(outstation(false));
        let frames = [
            segment(true, false, 0, &[1]),
            header_only(true, UNCONFIRMED_USER_DATA, OUTSTATION.wrap(), MASTER),
            segment(false, true, 1, &[2]),
        ];
        assert_eq!(h.deliver(&frames), Some(Item::Fragment(vec![1, 2])));
        assert!(h.writes().is_empty());
    }

    #[test]
    fn confirmed_data_frame_without_a_transport_header_is_acknowledged_and_ignored() {
        let mut h = Harness::new(outstation(false));
        let frames = [
            header_only(true, RESET_LINK_STATES, OUTSTATION.wrap(), MASTER),
            segment(true, false, 0, &[1]),
            header_only(true, CONFIRMED_USER_DATA_FCB, OUTSTATION.wrap(), MASTER),
            segment(false, true, 1, &[2]),
        ];
        assert_eq!(h.deliver(&frames), Some(Item::Fragment(vec![1, 2])));
        let ack = header_only(false, ACK, MASTER.wrap(), OUTSTATION);
        assert_eq!(h.writes(), [ack.clone(), ack]);
    }

    // catches a header the session starts with that is lost, delivered as if read twice, or that
    // leaves what was read before it ahead of it
    #[test]
    fn a_seeded_header_is_read_once_before_what_follows_it() {
        let mut h = Harness::new(master());
        let response = header_only(false, LINK_STATUS, MASTER.wrap(), OUTSTATION);
        h.queue(&[response[..5].to_vec()]);
        assert!(!h.read());
        let request = header_only(false, REQUEST_LINK_STATUS, MASTER.wrap(), OUTSTATION);
        h.receiver.reset(Some(&request.try_into().unwrap()));
        assert_eq!(
            h.deliver(&[response]),
            Some(Item::LinkStatusRequest(OUTSTATION))
        );
        assert!(h.read());
        assert_eq!(h.pop(), Some(Item::LinkStatusResponse(OUTSTATION)));
        assert!(!h.read());
        assert_eq!(
            h.writes(),
            [header_only(true, LINK_STATUS, OUTSTATION.wrap(), MASTER)]
        );
    }

    /// Read from `io` until `receiver` has something ready, returning true then, or false if it
    /// waits more than a second for a read
    async fn read(receiver: &mut Receiver, io: &mut PhysLayer) -> bool {
        let level = PhysDecodeLevel::Nothing;
        loop {
            match receiver.step_logged(CoreDecodeLevel::default()) {
                ReceiveStep::Input => return true,
                ReceiveStep::Read => {
                    let read = io.read(receiver.space(), level);
                    let Ok(result) = tokio::time::timeout(Duration::from_secs(1), read).await
                    else {
                        return false;
                    };
                    let (count, source) = result.unwrap();
                    receiver.received(count, source).unwrap();
                }
                step => panic!("unexpected {step:?}"),
            }
        }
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
            let mut receiver = Receiver::new(
                ReceiveConfig::udp(LinkConfig::stream(LinkErrorMode::Discard)),
                LinkRole::Outstation {
                    self_address: false,
                },
                OUTSTATION,
                MAX_APP_BYTES_PER_FRAME,
            );
            assert!(read(&mut receiver, &mut io).await);
            assert_eq!(
                receiver.pop().map(Item::from),
                Some(Item::Fragment(first_data.to_vec()))
            );
            assert!(read(&mut receiver, &mut io).await);
            assert_eq!(
                receiver.pop().map(Item::from),
                Some(Item::Fragment(second_data.to_vec()))
            );
        })
        .await;
    }
}
