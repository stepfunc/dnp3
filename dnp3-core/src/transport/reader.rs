// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::link::LinkErrorMode;
use crate::link::LinkReadMode;
use core::num::NonZeroU16;

use crate::decode::DecodeLevel;
use crate::driver::PhysAddr;
use crate::link::constant::LINK_HEADER_LENGTH;
use crate::link::error::{LinkFault, LogicError};
use crate::link::header::{FrameInfo, FrameType};
use crate::link::layer::{self, Layer, Local};
use crate::link::parser::FramePayload;
use crate::link::{EndpointAddress, LinkConfig, LinkRole};
use crate::transport::assembler::{Assembler, Discard};
use crate::transport::display::SegmentDisplay;
use crate::transport::header::Header;
use crate::transport::writer::{Chunk, FrameFormatter, Transmission};
use crate::transport::{LinkLayerMessage, LinkLayerMessageType, Outbound, TransportData};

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
    pub(crate) fn log(self, level: DecodeLevel) {
        match self {
            Self::Link(event) => event.log(level.link),
            Self::Segment(header, data) => {
                if level.transport.enabled() {
                    info!(
                        "TRANSPORT RX - {}",
                        SegmentDisplay::new(header, data, level.transport)
                    );
                }
            }
            Self::NoTransportHeader => warn!("received link data frame with no payload"),
            Self::Discarded(reason) => reason.log(),
        }
    }
}

/// How a master or outstation reads what its transport receives: a stream, whose link layer treats
/// a malformed frame as configured and whose frames may span reads, or a UDP socket, whose reads
/// return whole datagrams and whose link layer discards malformed frames
#[derive(Copy, Clone, Debug)]
pub(crate) struct ReceiveConfig(Receive);

/// What a [`ReceiveConfig`] reads, so no other combination can be built
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Receive {
    Stream(LinkErrorMode),
    Udp(LinkReadMode),
}

impl ReceiveConfig {
    /// Read a stream, such as TCP, TLS or a serial port, whose link layer treats a malformed frame
    /// as `error_mode` says. Link frames may span reads.
    pub(crate) const fn stream(error_mode: LinkErrorMode) -> Self {
        Self(Receive::Stream(error_mode))
    }

    /// Read a UDP socket, whose reads return whole datagrams, with a link layer that discards
    /// malformed frames, since any sender can send one, and treats frames that span datagrams as
    /// `read_mode` says
    pub(crate) const fn udp(read_mode: LinkReadMode) -> Self {
        Self(Receive::Udp(read_mode))
    }

    /// The link layer's configuration
    fn link(self) -> LinkConfig {
        match self.0 {
            Receive::Stream(error_mode) => LinkConfig::stream(error_mode),
            Receive::Udp(read_mode) => LinkConfig {
                error_mode: LinkErrorMode::Discard,
                read_mode,
            },
        }
    }

    /// Whether the transport's reads return whole datagrams, which decides the space each gets
    fn datagram_socket(self) -> bool {
        matches!(self.0, Receive::Udp(_))
    }
}

/// The link and transport layers of a full stack, which both cores embed: what is received, the
/// link-layer reply that goes on the wire before anything else, the formatter of what is sent, and
/// the level they log at
pub(crate) struct Stack {
    receiver: Receiver,
    formatter: FrameFormatter,
    level: DecodeLevel,
}

impl Stack {
    /// The stack of an endpoint in `role` that answers to the `locals` addresses, receiving as
    /// `config` says fragments of up to `max_rx_fragment` bytes, logging nothing until
    /// [`Self::set_level`]
    pub(crate) fn new(
        config: ReceiveConfig,
        role: LinkRole,
        locals: &[Local],
        max_rx_fragment: usize,
    ) -> Self {
        Self {
            receiver: Receiver::new(config, role, locals, max_rx_fragment),
            formatter: FrameFormatter::new(role),
            level: DecodeLevel::default(),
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
    pub(crate) fn set_level(&mut self, level: DecodeLevel) {
        self.level = level;
    }

    /// The level [`Self::set_level`] last set
    pub(crate) fn level(&self) -> DecodeLevel {
        self.level
    }

    pub(crate) fn receiver(&mut self) -> &mut Receiver {
        &mut self.receiver
    }

    /// The link-layer reply the receive side owes, if any, which goes on the wire before anything
    /// else: a poll offers it before the core's phase runs
    pub(crate) fn reply(&self) -> Option<[u8; LINK_HEADER_LENGTH]> {
        self.receiver.reply
    }

    /// What a staged transmission offers next: the next frame of `outbound` from `source`, from
    /// where `frames` says it got, formatted and logged. No reply is owed by then: a poll offers
    /// one first
    pub(crate) fn offer(
        &mut self,
        frames: &mut Transmission,
        source: EndpointAddress,
        outbound: Outbound<'_>,
    ) -> Result<Frame, LinkFault> {
        let len = self
            .formatter
            .prepare(frames, source, outbound, self.level)?;
        Ok(Frame {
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
            Offer::Frame(Frame { len, destination }) => Chunk {
                bytes: self.formatter.bytes(*len),
                destination: *destination,
            },
        }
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
    /// the link-layer reply the receive side owes
    Reply([u8; LINK_HEADER_LENGTH]),
    /// the next frame of a transmission
    Frame(Frame),
}

/// A frame of a transmission that the formatter holds ready: its `len` bytes, for `destination`.
/// It's all a core's phase can offer, so a link-layer reply comes only from the receive side
#[derive(Copy, Clone)]
pub(crate) struct Frame {
    len: NonZeroU16,
    destination: PhysAddr,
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
        locals: &[Local],
        max_rx_fragment: usize,
    ) -> Self {
        Self {
            link: Layer::new(config.link(), max_rx_fragment, role, locals),
            assembler: Assembler::new(max_rx_fragment),
            pending_link_layer_message: None,
            datagram_socket: config.datagram_socket(),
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
    pub(crate) fn step_logged(&mut self, level: DecodeLevel) -> ReceiveStep {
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
    pub(crate) fn prepare_read(&mut self) -> ReceiveStep {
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

    use crate::link::constant::{MAX_APP_BYTES_PER_FRAME, MAX_LINK_FRAME_LENGTH};
    use crate::link::header::Destination;
    use crate::link::layer::Local;
    use crate::link::test_data;
    use crate::link::{EndpointAddress, LinkReadMode, LinkRole};
    use crate::transport::reader::{ReceiveConfig, ReceiveStep, Receiver};
    use crate::transport::test_support::*;
    use crate::transport::TransportData;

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

    // catches a reply that is forgotten once it's returned, or returned before its frame is passed
    // up and the frame lost with it: a caller interrupted while it writes the reply, which steps
    // again without reporting it written, would never write it, or never get the fragment
    #[test]
    fn a_reply_not_yet_written_is_returned_again_and_its_frame_passed_up_once() {
        let mut h = Harness::new(outstation(false));
        let reset = header_only(true, RESET_LINK_STATES, OUTSTATION.wrap(), MASTER);
        let header = link_header(true, CONFIRMED_USER_DATA_FCB, OUTSTATION.wrap(), MASTER);
        let data = test_data::data_frame(header, test_data::segment(true, true, 0), &[1, 2]);
        h.queue(&[reset, data]);
        let ack = header_only(false, ACK, MASTER.wrap(), OUTSTATION);
        let ack = ReceiveStep::Reply(ack.try_into().unwrap());
        assert_eq!(h.step(), ack);
        h.receiver.reply_written();

        // interrupted twice
        assert_eq!(h.step(), ack);
        assert_eq!(h.step(), ack);
        assert_eq!(h.step(), ack);
        h.receiver.reply_written();
        assert_eq!(h.step(), ReceiveStep::Input);
        assert_eq!(h.pop(), Some(Item::Fragment(vec![1, 2])));
        assert_eq!(h.step(), ReceiveStep::Read);
        assert_eq!(h.pop(), None);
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

    // catches a reader that drops what follows a frame to an address it doesn't answer, losing a
    // request to another station sent right after it, as frames on a TCP stream are
    #[test]
    fn a_frame_to_another_address_leaves_the_request_after_it() {
        let station = EndpointAddress::raw(1025);
        let locals = [Local::new(OUTSTATION), Local::new(station)];
        let mut h = Harness::new(receiver_of(LinkRole::Outstation, &locals));
        h.queue(&[
            segment_to(EndpointAddress::raw(2), true, true, 0, &[1]),
            segment_to(station, true, true, 1, &[2]),
        ]);
        assert!(h.read());
        let Some(TransportData::Fragment(fragment)) = h.receiver.pop() else {
            panic!("expected a fragment");
        };
        assert_eq!(fragment.info.destination, Destination::Station(station));
        assert_eq!(fragment.data, [2]);
    }

    /// A UDP socket reads into the space a datagram socket gets, whatever its parser. The second
    /// datagram here is a full-size one after part of a frame, which the space a stream gets
    /// would be a byte short of, truncating it.
    #[test]
    fn udp_socket_with_a_stream_parser_reads_full_size_datagrams_that_end_in_part_of_a_frame() {
        // the smallest fragment size, which one frame carries
        let mut h = Harness::new(Receiver::new(
            ReceiveConfig::udp(LinkReadMode::Stream),
            LinkRole::Outstation,
            &[Local::new(OUTSTATION)],
            MAX_APP_BYTES_PER_FRAME,
        ));
        let first_data = [0xAA; MAX_APP_BYTES_PER_FRAME];
        let second_data = [0xBB; MAX_APP_BYTES_PER_FRAME];
        let first = segment(true, true, 0, &first_data);
        let second = segment(true, true, 1, &second_data);
        let (first_start, first_end) = first.split_at_checked(283).unwrap();
        let (second_start, second_end) = second.split_at_checked(283).unwrap();
        let ack = header_only(false, ACK, MASTER.wrap(), OUTSTATION);
        // the outstation ignores the ACKs; the first one is what leaves the stream space short
        let datagrams = [
            [&ack, first_start].concat(),
            [first_end, second_start].concat(),
            [second_end, &ack].concat(),
        ];
        assert_eq!(datagrams[1].len(), MAX_LINK_FRAME_LENGTH);
        h.queue_datagrams(datagrams);

        assert!(h.read());
        assert_eq!(h.pop(), Some(Item::Fragment(first_data.to_vec())));
        assert!(h.read());
        assert_eq!(h.pop(), Some(Item::Fragment(second_data.to_vec())));
    }
}
