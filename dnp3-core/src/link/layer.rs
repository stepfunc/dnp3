// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use alloc::boxed::Box;

use crate::decode::LinkDecodeLevel;
use crate::driver::PhysAddr;
use crate::link::constant::{LINK_HEADER_LENGTH, MIN_HEADER_LENGTH_VALUE};
use crate::link::display::LinkDisplay;
use crate::link::error::{LinkFault, LogicError};
use crate::link::format::header_bytes;
use crate::link::function::Function;
use crate::link::header::{
    AnyAddress, BroadcastConfirmMode, ControlField, Destination, FrameInfo, FrameType, Header,
    LinkLayerMessageType,
};
use crate::link::parser::FramePayload;
use crate::link::reader::{log_frame, log_partial_datagram, Reader, Step};
use crate::link::{EndpointAddress, LinkConfig, LinkRole};

/// A link address the layer answers to, and whether it also answers the self address
#[derive(Copy, Clone, Debug)]
pub(crate) struct Local {
    pub(crate) address: EndpointAddress,
    pub(crate) self_address: bool,
}

impl Local {
    /// `address`, which doesn't answer the self address
    pub(crate) fn new(address: EndpointAddress) -> Self {
        Self {
            address,
            self_address: false,
        }
    }
}

/// The secondary station state of one local address, owned by the peer that last reset the link
#[derive(Copy, Clone)]
enum SecondaryState {
    NotReset,
    Reset {
        source: EndpointAddress,
        expected_fcb: bool,
    },
}

/// A local address and its secondary state
struct Entry {
    local: Local,
    state: SecondaryState,
}

/// The link layer of one endpoint, which answers to one or more local addresses (IEEE 1815-2012
/// 9.2.5.1), each with its own secondary state (9.2.6.1 as amended by TB2018-002)
///
/// The table of local addresses is fixed when the layer is built. Frames to an address that isn't
/// in it are ignored. The self address resolves to the first entry that answers it.
pub(crate) struct Layer {
    role: LinkRole,
    table: Box<[Entry]>,
    reader: Reader,
}

pub(crate) struct Reply {
    /// the local address the reply comes from
    source: EndpointAddress,
    /// where it goes
    address: EndpointAddress,
    function: Function,
}

/// A frame [`Layer::next_frame`] processed
pub(crate) struct Frame {
    /// what the frame passes up, if anything
    pub(crate) info: Option<FrameInfo>,
    /// the formatted reply the frame needs, if any, which goes to where the frame came from
    pub(crate) reply: Option<[u8; LINK_HEADER_LENGTH]>,
}

/// What [`Layer::next_frame`] reports, which [`Event::log`] logs
#[derive(Copy, Clone)]
pub(crate) enum Event<'a> {
    /// a frame was read, with its payload
    Received(Header, &'a [u8]),
    /// a datagram of this length held no complete frame, so it was discarded
    PartialDatagram(usize),
    /// a frame was ignored
    Ignored(Ignored),
    /// a reply with this header was formatted
    Replied(Header),
}

impl Event<'_> {
    pub(crate) fn log(self, level: LinkDecodeLevel) {
        match self {
            Self::Received(header, payload) => log_frame(header, payload, level),
            Self::PartialDatagram(length) => log_partial_datagram(length),
            Self::Ignored(reason) => reason.log(),
            Self::Replied(header) => {
                if level.enabled() {
                    info!("LINK TX - {}", LinkDisplay::new(header, &[], level));
                }
            }
        }
    }
}

/// Why the link layer ignored a frame
///
/// The reasons that depend on where the frame was sent name its resolved destination, since the
/// link layer logs outside the span of any station.
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) enum Ignored {
    UnknownSource(AnyAddress),
    OtherDestination(EndpointAddress),
    SelfAddress,
    ReservedDestination(u16),
    BroadcastToMaster,
    BroadcastFunction(Function),
    UnconfirmedWithFcv(Destination),
    ResetWithFcv(Destination),
    ConfirmedWithoutFcv(Destination),
    /// confirmed user data sent to a broadcast address of a link layer with other than one local
    /// address, whose secondary states the broadcast can't all follow
    ConfirmedBroadcast,
    /// confirmed user data or a link test from a source that does not own the secondary state of
    /// its destination, because the link was never reset or another source reset it since
    NotReset(Function, Destination),
    /// confirmed user data that repeats the previous frame's FCB
    RepeatedFcb(Destination),
    LinkStatusWithFcv(Destination),
    TestLinkWithoutFcv(Destination),
    Function(Function),
}

impl Ignored {
    /// log the reason, which [`Layer::next_frame`] reports
    pub(crate) fn log(self) {
        match self {
            Self::OtherDestination(_) => debug!("{self}"),
            Self::NotReset(..) | Self::RepeatedFcb(_) => info!("{self}"),
            _ => warn!("{self}"),
        }
    }
}

impl core::fmt::Display for Ignored {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::UnknownSource(x) => write!(f, "ignoring frame from unknown source address: {x}"),
            Self::OtherDestination(x) => write!(f, "ignoring frame sent to address: {x}"),
            Self::SelfAddress => f.write_str("ignoring frame sent to self address"),
            Self::ReservedDestination(x) => {
                write!(f, "ignoring frame sent to reserved address: {x}")
            }
            Self::BroadcastToMaster => f.write_str("ignoring broadcast frame sent to master"),
            Self::BroadcastFunction(x) => {
                write!(f, "ignoring broadcast frame with function: {x:?}")
            }
            Self::UnconfirmedWithFcv(x) => {
                write!(f, "ignoring unconfirmed user data to {x} with FCV bit set")
            }
            Self::ResetWithFcv(x) => {
                write!(f, "ignoring reset link states request to {x} with FCV bit set")
            }
            Self::ConfirmedWithoutFcv(x) => {
                write!(f, "ignoring confirmed user data to {x} with FCV bit NOT set")
            }
            Self::ConfirmedBroadcast => f.write_str(
                "ignoring confirmed user data sent to a broadcast address of several outstations",
            ),
            Self::NotReset(function, x) => write!(
                f,
                "ignoring {function:?} to {x} from a source that does not own its link secondary state",
            ),
            Self::RepeatedFcb(x) => {
                write!(f, "ignoring confirmed user data to {x} with non-matching fcb")
            }
            Self::LinkStatusWithFcv(x) => {
                write!(f, "ignoring request link status to {x} with FCV bit set")
            }
            Self::TestLinkWithoutFcv(x) => {
                write!(f, "ignoring test link states to {x} without FCV bit set")
            }
            Self::Function(x) => write!(f, "ignoring frame with function code: {x:?}"),
        }
    }
}

impl Layer {
    /// A layer in `role` that answers to the `locals` addresses, in that order
    pub(crate) fn new(
        link_config: LinkConfig,
        max_rx_fragment_size: usize,
        role: LinkRole,
        locals: &[Local],
    ) -> Self {
        Self {
            role,
            table: locals
                .iter()
                .map(|local| Entry {
                    local: *local,
                    state: SecondaryState::NotReset,
                })
                .collect(),
            reader: Reader::new(link_config, max_rx_fragment_size),
        }
    }

    /// Forget the link state of every local address and the bytes read, starting the read buffer
    /// over with `header` if there is one, as if it had been read, which a session started with
    /// the header that identified its connection processes first
    pub(crate) fn reset(&mut self, header: Option<&[u8; LINK_HEADER_LENGTH]>) {
        for entry in self.table.iter_mut() {
            entry.state = SecondaryState::NotReset;
        }
        self.reader.reset(header);
    }

    /// Process the next frame the reader holds, passing what to log to `log`, or return `None`
    /// if it needs more bytes
    pub(crate) fn next_frame<L: FnMut(Event<'_>)>(
        &mut self,
        payload: &mut FramePayload,
        mut log: L,
    ) -> Result<Option<Frame>, LinkFault> {
        let header = match self.reader.step(payload)? {
            Step::Frame(header) => header,
            Step::NeedData => return Ok(None),
            Step::PartialDatagram(length) => {
                log(Event::PartialDatagram(length));
                return Ok(None);
            }
        };
        log(Event::Received(header, payload.get()));
        let source = self.reader.source();
        let (info, reply) =
            self.process_header(header, source, |reason| log(Event::Ignored(reason)));
        let reply = reply.map(|reply| {
            let header = self.get_header(reply);
            log(Event::Replied(header));
            Self::format_reply(header)
        });
        Ok(Some(Frame { info, reply }))
    }

    /// Prepare the space to read more bytes into, which [`Reader::read_space`] describes
    pub(crate) fn prepare_read(&mut self) -> Result<(), LogicError> {
        self.reader.read_space().map(|_| ())
    }

    /// Record that `count` bytes from `source` were read into [`Self::space`], as
    /// [`Reader::received`] does
    pub(crate) fn received(&mut self, count: usize, source: PhysAddr) -> Result<(), LogicError> {
        self.reader.received(count, source)
    }

    /// The space the last [`Self::prepare_read`] prepared
    pub(crate) fn space(&mut self) -> &mut [u8] {
        self.reader.space()
    }

    /// Where the bytes read so far came from
    pub(crate) fn source(&self) -> PhysAddr {
        self.reader.source()
    }

    pub(crate) fn get_header(&self, reply: Reply) -> Header {
        Header::new(
            ControlField::new(self.role.dir_bit(), reply.function),
            reply.address.wrap(),
            reply.source.wrap(),
        )
    }

    pub(crate) fn format_reply(header: Header) -> [u8; LINK_HEADER_LENGTH] {
        header_bytes(header, MIN_HEADER_LENGTH_VALUE)
    }
}

/// Where a frame goes: an entry of the table, or a broadcast address
enum Target<'a> {
    Entry(&'a mut Entry),
    /// with the only entry of a table that has one, whose secondary state a confirmed
    /// broadcast uses
    Broadcast {
        mode: BroadcastConfirmMode,
        only: Option<&'a mut Entry>,
    },
}

impl Target<'_> {
    fn destination(&self) -> Destination {
        match self {
            Self::Entry(entry) => Destination::Station(entry.local.address),
            Self::Broadcast { mode, .. } => Destination::Broadcast(*mode),
        }
    }

    /// Process a frame sent here from `source` with `control`, received from `addr`
    fn process<F: FnMut(Ignored)>(
        self,
        control: ControlField,
        source: EndpointAddress,
        addr: PhysAddr,
        ignore: &mut F,
    ) -> (Option<FrameInfo>, Option<Reply>) {
        let destination = self.destination();
        let info = |frame_type| FrameInfo::new(source, destination, frame_type, addr);
        match (control.func, self) {
            (Function::PriUnconfirmedUserData, _) if control.fcv => {
                ignored(ignore, Ignored::UnconfirmedWithFcv(destination))
            }
            (Function::PriUnconfirmedUserData, _) => (Some(info(FrameType::Data)), None),
            (Function::PriConfirmedUserData, _) if !control.fcv => {
                ignored(ignore, Ignored::ConfirmedWithoutFcv(destination))
            }
            (
                Function::PriConfirmedUserData,
                Self::Entry(entry)
                | Self::Broadcast {
                    only: Some(entry), ..
                },
            ) => entry.process_confirmed_data(control, info(FrameType::Data), ignore),
            (Function::PriConfirmedUserData, Self::Broadcast { only: None, .. }) => {
                ignored(ignore, Ignored::ConfirmedBroadcast)
            }
            // broadcasts may only carry user data
            (function, Self::Broadcast { .. }) => {
                ignored(ignore, Ignored::BroadcastFunction(function))
            }
            (Function::PriResetLinkStates, Self::Entry(_)) if control.fcv => {
                ignored(ignore, Ignored::ResetWithFcv(destination))
            }
            (Function::PriResetLinkStates, Self::Entry(entry)) => {
                (None, Some(entry.reset_link_states(source)))
            }
            (Function::PriRequestLinkStatus, Self::Entry(_)) if control.fcv => {
                ignored(ignore, Ignored::LinkStatusWithFcv(destination))
            }
            (Function::PriRequestLinkStatus, Self::Entry(entry)) => {
                let reply = Reply::new(entry.local.address, source, Function::SecLinkStatus);
                (
                    Some(info(FrameType::Message(
                        LinkLayerMessageType::LinkStatusRequest,
                    ))),
                    Some(reply),
                )
            }
            (Function::SecLinkStatus, Self::Entry(_)) => (
                Some(info(FrameType::Message(
                    LinkLayerMessageType::LinkStatusResponse,
                ))),
                None,
            ),
            (Function::PriTestLinkStates, Self::Entry(entry)) => {
                (None, entry.test_link_states(control, source, ignore))
            }
            (
                function @ (Function::SecAck
                | Function::SecNack
                | Function::SecNotSupported
                | Function::Unknown(_)),
                Self::Entry(_),
            ) => ignored(ignore, Ignored::Function(function)),
        }
    }
}

/// Pass `reason` to `ignore`, ignoring the frame
fn ignored<F: FnMut(Ignored)>(
    ignore: &mut F,
    reason: Ignored,
) -> (Option<FrameInfo>, Option<Reply>) {
    ignore(reason);
    (None, None)
}

impl Layer {
    /// Process a frame's header, passing the reason to `ignore` whenever the frame is ignored
    pub(crate) fn process_header<F: FnMut(Ignored)>(
        &mut self,
        header: Header,
        addr: PhysAddr,
        mut ignore: F,
    ) -> (Option<FrameInfo>, Option<Reply>) {
        // ignore frames sent from the same endpoint type
        if header.control.master == self.role.dir_bit() {
            // we don't log this
            return (None, None);
        }

        match self.validate_addresses(header) {
            Ok((source, target)) => target.process(header.control, source, addr, &mut ignore),
            Err(reason) => ignored(&mut ignore, reason),
        }
    }

    fn validate_addresses(
        &mut self,
        header: Header,
    ) -> Result<(EndpointAddress, Target<'_>), Ignored> {
        let source = match header.source {
            AnyAddress::Endpoint(source) => source,
            AnyAddress::Reserved(_) | AnyAddress::Broadcast(_) | AnyAddress::SelfAddress => {
                return Err(Ignored::UnknownSource(header.source));
            }
        };

        let target = match header.destination {
            AnyAddress::Endpoint(destination) => Target::Entry(
                self.table
                    .iter_mut()
                    .find(|x| x.local.address == destination)
                    .ok_or(Ignored::OtherDestination(destination))?,
            ),
            AnyAddress::SelfAddress => Target::Entry(
                self.table
                    .iter_mut()
                    .find(|x| x.local.self_address)
                    .ok_or(Ignored::SelfAddress)?,
            ),
            AnyAddress::Reserved(destination) => {
                return Err(Ignored::ReservedDestination(destination));
            }
            AnyAddress::Broadcast(mode) => match self.role {
                LinkRole::Master => return Err(Ignored::BroadcastToMaster),
                LinkRole::Outstation => Target::Broadcast {
                    mode,
                    only: match &mut *self.table {
                        [only] => Some(only),
                        _ => None,
                    },
                },
            },
        };

        Ok((source, target))
    }
}

impl Entry {
    /// Reset the secondary state for `source`, returning the acknowledgement
    fn reset_link_states(&mut self, source: EndpointAddress) -> Reply {
        self.state = SecondaryState::Reset {
            source,
            expected_fcb: true,
        };
        Reply::new(self.local.address, source, Function::SecAck)
    }

    /// Check the FCB of a confirmed frame from `source`: `None` if `source` doesn't own the
    /// secondary state, otherwise whether the FCB is the expected one, which then toggles
    fn take_fcb(&mut self, source: EndpointAddress, fcb: bool) -> Option<bool> {
        let SecondaryState::Reset {
            source: owner,
            expected_fcb,
        } = self.state
        else {
            return None;
        };
        if owner != source {
            return None;
        }
        let expected = fcb == expected_fcb;
        if expected {
            self.state = SecondaryState::Reset {
                source,
                expected_fcb: !expected_fcb,
            };
        }
        Some(expected)
    }

    /// Acknowledge a link test from `source`, which uses the FCB as confirmed user data does but
    /// carries nothing to pass up, so a repeat is acknowledged again (IEEE 1815-2012 Table 9-7
    /// rows 16 and 17). One without the FCV bit, or from a source that doesn't own the link, is
    /// ignored (rows 4, 5 and 15 allow silence).
    fn test_link_states<F: FnMut(Ignored)>(
        &mut self,
        control: ControlField,
        source: EndpointAddress,
        ignore: &mut F,
    ) -> Option<Reply> {
        let destination = Destination::Station(self.local.address);
        if !control.fcv {
            ignore(Ignored::TestLinkWithoutFcv(destination));
            return None;
        }
        if self.take_fcb(source, control.fcb).is_none() {
            ignore(Ignored::NotReset(control.func, destination));
            return None;
        }
        Some(Reply::new(self.local.address, source, Function::SecAck))
    }

    fn process_confirmed_data<F: FnMut(Ignored)>(
        &mut self,
        control: ControlField,
        info: FrameInfo,
        ignore: &mut F,
    ) -> (Option<FrameInfo>, Option<Reply>) {
        let Some(expected) = self.take_fcb(info.source, control.fcb) else {
            ignore(Ignored::NotReset(control.func, info.destination));
            return (None, None);
        };

        // a broadcast is never acknowledged
        let reply = match info.destination {
            Destination::Station(_) => Some(Reply::new(
                self.local.address,
                info.source,
                Function::SecAck,
            )),
            Destination::Broadcast(_) => None,
        };

        if !expected {
            ignore(Ignored::RepeatedFcb(info.destination));
            return (None, reply);
        }
        (Some(info), reply)
    }
}

impl Reply {
    fn new(source: EndpointAddress, address: EndpointAddress, function: Function) -> Self {
        Self {
            source,
            address,
            function,
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::link::LinkErrorMode;
    use crate::util::test_support::{ACK_FROM_OUTSTATION, MASTER_REPLY, OUTSTATION_REPLY};

    const MASTER: EndpointAddress = EndpointAddress::raw(1);
    const OUTSTATION: EndpointAddress = EndpointAddress::raw(1024);

    const STREAM: LinkConfig = LinkConfig::Stream(LinkErrorMode::Close);

    const ACK_FROM_MASTER: [u8; 10] = [0x05, 0x64, 0x05, 0x80, 0x00, 0x04, 0x01, 0x00, 0x6D, 0xC7];

    const BROADCASTS: [BroadcastConfirmMode; 3] = [
        BroadcastConfirmMode::Optional,
        BroadcastConfirmMode::Mandatory,
        BroadcastConfirmMode::NotRequired,
    ];

    fn master() -> Layer {
        Layer::new(STREAM, 2048, LinkRole::Master, &[Local::new(MASTER)])
    }

    fn outstation() -> Layer {
        Layer::new(
            STREAM,
            2048,
            LinkRole::Outstation,
            &[Local::new(OUTSTATION)],
        )
    }

    /// a frame header from the master (`from_master`) or the outstation, sent to `destination`
    fn header(from_master: bool, function: Function, destination: AnyAddress) -> Header {
        let source = if from_master { MASTER } else { OUTSTATION };
        Header::new(
            ControlField::new(from_master, function),
            destination,
            source.wrap(),
        )
    }

    struct Processed {
        info: Option<FrameInfo>,
        reply: Option<Vec<u8>>,
    }

    fn process(layer: &mut Layer, header: Header) -> Processed {
        let (info, reply) = layer.process_header(header, PhysAddr::NONE, |_| {});
        let reply = reply.map(|reply| {
            let header = layer.get_header(reply);
            Layer::format_reply(header).to_vec()
        });
        Processed { info, reply }
    }

    /// a link status request from `source` to the station at `destination`
    fn link_status_request(source: EndpointAddress, destination: EndpointAddress) -> FrameInfo {
        FrameInfo::new(
            source,
            Destination::Station(destination),
            FrameType::Message(LinkLayerMessageType::LinkStatusRequest),
            PhysAddr::NONE,
        )
    }

    #[test]
    fn outstation_replies_to_link_status_request() {
        let mut layer = outstation();
        let processed = process(
            &mut layer,
            header(true, Function::PriRequestLinkStatus, OUTSTATION.wrap()),
        );
        assert_eq!(
            processed.info,
            Some(link_status_request(MASTER, OUTSTATION))
        );
        assert_eq!(processed.reply.as_deref(), Some(&OUTSTATION_REPLY[..]));
    }

    #[test]
    fn outstation_acks_reset_link_states() {
        let mut layer = outstation();
        let processed = process(
            &mut layer,
            header(true, Function::PriResetLinkStates, OUTSTATION.wrap()),
        );
        assert_eq!(processed.info, None);
        assert_eq!(processed.reply.as_deref(), Some(&ACK_FROM_OUTSTATION[..]));
    }

    // catches the FCV check and the check that a confirmed broadcast has one entry to act on
    // swapped, which reports the other reason (the property accepts either): to an outstation
    // with two addresses, a confirmed broadcast without FCV breaks both rules
    #[test]
    fn confirmed_broadcast_without_fcv_reports_the_missing_fcv() {
        let mut layer = Layer::new(
            STREAM,
            2048,
            LinkRole::Outstation,
            &[
                Local::new(OUTSTATION),
                Local::new(EndpointAddress::raw(1025)),
            ],
        );
        let mode = BroadcastConfirmMode::Optional;
        let header = header(
            true,
            Function::PriConfirmedUserData,
            AnyAddress::Broadcast(mode),
        );
        let mut reasons = Vec::new();
        let (info, reply) = layer.process_header(header, PhysAddr::NONE, |x| reasons.push(x));
        assert_eq!(info, None);
        assert!(reply.is_none());
        assert_eq!(
            reasons,
            [Ignored::ConfirmedWithoutFcv(Destination::Broadcast(mode))]
        );
    }

    #[test]
    fn master_replies_to_link_status_request() {
        let mut layer = master();
        let processed = process(
            &mut layer,
            header(false, Function::PriRequestLinkStatus, MASTER.wrap()),
        );
        assert_eq!(
            processed.info,
            Some(link_status_request(OUTSTATION, MASTER))
        );
        assert_eq!(processed.reply.as_deref(), Some(&MASTER_REPLY[..]));
    }

    #[test]
    fn master_acks_reset_link_states() {
        let mut layer = master();
        let processed = process(
            &mut layer,
            header(false, Function::PriResetLinkStates, MASTER.wrap()),
        );
        assert_eq!(processed.info, None);
        assert_eq!(processed.reply.as_deref(), Some(&ACK_FROM_MASTER[..]));
    }

    /// the lowest and highest reserved addresses
    const RESERVED: [u16; 2] = [0xFFF0, 0xFFFB];

    /// the functions the link layer never acts on: the secondary functions other than link status,
    /// and unknown primary and secondary codes
    const IGNORED_FUNCTIONS: [Function; 5] = [
        Function::SecAck,
        Function::SecNack,
        Function::SecNotSupported,
        Function::Unknown(0x41),
        Function::Unknown(0x0E),
    ];

    /// Property: for a master and an outstation channel of one to three local addresses, any of
    /// which may answer the self address, frame by frame through up to 64 frames and session ends,
    /// what `process_header` delivers, the reply it asks for and its source, and the reason it
    /// ignores a frame follow a model in which each local address has its own secondary state,
    /// owned by the peer whose reset to that address was last accepted, until the session ends.
    /// Frames that fail any check leave every state unchanged, a frame to the self address goes to
    /// the first local address that answers it, and a reply's header carries the layer's DIR bit
    /// and comes from the local address the frame went to. Confirmed user data to a broadcast
    /// address follows the one secondary state of a layer with one local address, and is ignored
    /// by a layer with several.
    ///
    /// The model is written from the rules and is independent of the layer. It keys its secondary
    /// states by address. Where several reasons to ignore a frame apply, it accepts any one of
    /// them, so which one the layer reports, which is only logged, isn't pinned. The expected
    /// reply header is built with `ControlField::new`; the four reply examples above pin the reply
    /// bytes.
    ///
    /// The generator draws a master, or an outstation with one to three of three candidate
    /// addresses in any order, each answering the self address or not; three peers, favoring the
    /// first so it often sends again after its own reset; functions weighted toward reset,
    /// confirmed user data and link tests, which share the FCB, plus every function the layer
    /// never acts on; an FCV bit that is wrong
    /// for the function now and then and any FCB; destinations that are mostly one of the layer's
    /// own addresses, and otherwise a candidate address the layer may not have, the self address,
    /// a broadcast address, the reserved bounds or another endpoint; sources that are mostly a peer
    /// and otherwise the self, broadcast or reserved addresses; a frame from the same type of
    /// endpoint now and then; and a UDP source address or none. It is built to reach ownership
    /// passing between peers, a reset to one address letting nothing through to another, repeated
    /// FCBs (acknowledged, not delivered), link tests between confirmed user data, confirmed
    /// broadcasts and every ignore reason. The fixed
    /// op lists below run particular histories through the same model on fixed tables. Not
    /// exercised: `Layer::next_frame`, which takes frames from the reader and formats their
    /// replies, and the transport reader's `step` and its async wrapper, which read frames and
    /// queue the replies through the physical layer (the transport reader and `phys/mod.rs` tests
    /// cover them).
    mod properties {
        use std::collections::BTreeMap;

        use super::*;
        use core::net::{Ipv4Addr, SocketAddr};
        use proptest::prelude::*;

        /// the peers that send frames, any of which can own a secondary state
        const PEERS: [EndpointAddress; 3] = [
            EndpointAddress::raw(10),
            EndpointAddress::raw(11),
            EndpointAddress::raw(12),
        ];

        /// the addresses an outstation's table takes, in some order, some of them
        const CANDIDATES: [EndpointAddress; 3] = [
            OUTSTATION,
            EndpointAddress::raw(20),
            EndpointAddress::raw(1026),
        ];

        /// an endpoint address that is never the layer's own
        const OTHER: EndpointAddress = EndpointAddress::raw(2);

        /// A layer's role and the local addresses of its table, in order
        #[derive(Clone, Debug)]
        struct Setup {
            role: LinkRole,
            locals: Vec<Local>,
        }

        impl Setup {
            fn master() -> Self {
                Self {
                    role: LinkRole::Master,
                    locals: vec![Local::new(MASTER)],
                }
            }

            /// an outstation answering to `locals`, given as addresses and whether each answers
            /// the self address
            fn outstation(locals: &[(EndpointAddress, bool)]) -> Self {
                Self {
                    role: LinkRole::Outstation,
                    locals: locals
                        .iter()
                        .map(|&(address, self_address)| Local {
                            address,
                            self_address,
                        })
                        .collect(),
                }
            }

            fn is_master(&self) -> bool {
                matches!(self.role, LinkRole::Master)
            }

            /// the local address at `index`, wrapped to the table's length
            fn local(&self, index: usize) -> EndpointAddress {
                self.locals.iter().cycle().nth(index).unwrap().address
            }

            fn layer(&self) -> Layer {
                Layer::new(STREAM, 2048, self.role, &self.locals)
            }
        }

        /// the tables the fixed op lists run on
        fn setups() -> [Setup; 6] {
            let [a, b, c] = CANDIDATES;
            [
                Setup::master(),
                Setup::outstation(&[(a, false)]),
                Setup::outstation(&[(a, true)]),
                Setup::outstation(&[(a, false), (b, true)]),
                Setup::outstation(&[(b, true), (a, true), (c, false)]),
                Setup::outstation(&[(c, false), (a, false), (b, false)]),
            ]
        }

        /// whether a frame with `func` must have its FCV bit set
        fn needs_fcv(func: Function) -> bool {
            matches!(
                func,
                Function::PriConfirmedUserData | Function::PriTestLinkStates
            )
        }

        #[derive(Copy, Clone, Debug)]
        enum To {
            /// the layer's local address at this index, wrapped to the table's length
            Local(usize),
            Other(AnyAddress),
        }

        #[derive(Copy, Clone, Debug)]
        struct Frame {
            /// sent by the same type of endpoint as the layer
            same_type: bool,
            func: Function,
            fcb: bool,
            fcv: bool,
            destination: To,
            source: AnyAddress,
            addr: PhysAddr,
        }

        impl Frame {
            /// `func` from `peer` to the layer's first address, with FCB clear and the FCV bit the
            /// function needs
            fn new(func: Function, peer: EndpointAddress) -> Self {
                Self {
                    same_type: false,
                    func,
                    fcb: false,
                    fcv: needs_fcv(func),
                    destination: To::Local(0),
                    source: peer.wrap(),
                    addr: PhysAddr::NONE,
                }
            }

            fn to(self, destination: AnyAddress) -> Self {
                Self {
                    destination: To::Other(destination),
                    ..self
                }
            }

            fn to_local(self, index: usize) -> Self {
                Self {
                    destination: To::Local(index),
                    ..self
                }
            }

            fn from(self, source: AnyAddress) -> Self {
                Self { source, ..self }
            }

            fn fcb(self, fcb: bool) -> Self {
                Self { fcb, ..self }
            }

            fn fcv(self, fcv: bool) -> Self {
                Self { fcv, ..self }
            }

            fn same_type(self) -> Self {
                Self {
                    same_type: true,
                    ..self
                }
            }

            fn header(&self, setup: &Setup) -> Header {
                let control = ControlField {
                    func: self.func,
                    master: setup.is_master() == self.same_type,
                    fcb: self.fcb,
                    fcv: self.fcv,
                };
                let destination = match self.destination {
                    To::Local(index) => setup.local(index).wrap(),
                    To::Other(x) => x,
                };
                Header::new(control, destination, self.source)
            }
        }

        #[derive(Copy, Clone, Debug)]
        enum Op {
            Frame(Frame),
            /// the session ended, so the layer is reset before the next one
            EndSession,
        }

        /// A link secondary state, with the policy that one peer owns it: the peer whose reset was
        /// last accepted, until the session ends
        #[derive(Copy, Clone, Debug, PartialEq)]
        enum State {
            NotReset,
            Reset {
                owner: EndpointAddress,
                expected_fcb: bool,
            },
        }

        /// The secondary state of each local address of a layer, keyed by address
        #[derive(Clone, Debug, PartialEq)]
        struct Model {
            states: BTreeMap<EndpointAddress, State>,
        }

        /// A reply: from, to and function
        type ReplyTo = (EndpointAddress, EndpointAddress, Function);

        /// What the layer did with a frame
        #[derive(Clone, Debug, PartialEq)]
        struct Outcome {
            info: Option<FrameInfo>,
            reply: Option<ReplyTo>,
            ignored: Vec<Ignored>,
        }

        /// What the layer must do with a frame
        #[derive(Clone, Debug)]
        struct Expected {
            info: Option<FrameInfo>,
            reply: Option<ReplyTo>,
            /// every reason that applies to a frame the layer must ignore; it reports one of them
            reasons: Vec<Ignored>,
        }

        impl Expected {
            fn silent() -> Self {
                Self {
                    info: None,
                    reply: None,
                    reasons: Vec::new(),
                }
            }

            fn ignored(reasons: Vec<Ignored>) -> Self {
                Self {
                    info: None,
                    reply: None,
                    reasons,
                }
            }

            fn accepts(&self, actual: &Outcome) -> bool {
                let ignored = match actual.ignored[..] {
                    [] => self.reasons.is_empty(),
                    [reason] => self.reasons.contains(&reason),
                    _ => false,
                };
                ignored && actual.info == self.info && actual.reply == self.reply
            }
        }

        impl Model {
            fn new(setup: &Setup) -> Self {
                Self {
                    states: setup
                        .locals
                        .iter()
                        .map(|x| (x.address, State::NotReset))
                        .collect(),
                }
            }

            fn reset(&mut self) {
                for state in self.states.values_mut() {
                    *state = State::NotReset;
                }
            }

            /// The secondary state of `local` takes a confirmed frame from `source` with `fcb`:
            /// `None` if `source` doesn't own it, otherwise whether the FCB was the expected one,
            /// which it then toggles
            fn take_fcb(
                &mut self,
                local: EndpointAddress,
                source: EndpointAddress,
                fcb: bool,
            ) -> Option<bool> {
                let State::Reset {
                    owner,
                    expected_fcb,
                } = self.states[&local]
                else {
                    return None;
                };
                if owner != source {
                    return None;
                }
                if fcb == expected_fcb {
                    self.states.insert(
                        local,
                        State::Reset {
                            owner,
                            expected_fcb: !expected_fcb,
                        },
                    );
                }
                Some(fcb == expected_fcb)
            }

            fn step(&mut self, setup: &Setup, header: Header, addr: PhysAddr) -> Expected {
                let control = header.control;
                // a frame from an endpoint of the same type is dropped without a reason
                if control.master == setup.is_master() {
                    return Expected::silent();
                }

                let mut reasons = Vec::new();
                let source = match header.source {
                    AnyAddress::Endpoint(x) => Some(x),
                    other => {
                        reasons.push(Ignored::UnknownSource(other));
                        None
                    }
                };

                let is_user_data = matches!(
                    control.func,
                    Function::PriUnconfirmedUserData | Function::PriConfirmedUserData
                );
                let mut destination = None;
                match (header.destination, setup.role) {
                    (AnyAddress::Endpoint(x), _) if self.states.contains_key(&x) => {
                        destination = Some(Destination::Station(x));
                    }
                    (AnyAddress::Endpoint(x), _) => reasons.push(Ignored::OtherDestination(x)),
                    (AnyAddress::SelfAddress, _) => {
                        match setup.locals.iter().find(|x| x.self_address) {
                            Some(first) => destination = Some(Destination::Station(first.address)),
                            None => reasons.push(Ignored::SelfAddress),
                        }
                    }
                    (AnyAddress::Reserved(x), _) => reasons.push(Ignored::ReservedDestination(x)),
                    (AnyAddress::Broadcast(_), LinkRole::Master) => {
                        reasons.push(Ignored::BroadcastToMaster)
                    }
                    (AnyAddress::Broadcast(mode), LinkRole::Outstation) => {
                        destination = Some(Destination::Broadcast(mode));
                        if !is_user_data {
                            reasons.push(Ignored::BroadcastFunction(control.func));
                        }
                    }
                }

                // these name the destination, so they're reported only once it's resolved
                if let Some(destination) = destination {
                    match (control.func, control.fcv) {
                        (Function::PriUnconfirmedUserData, true) => {
                            reasons.push(Ignored::UnconfirmedWithFcv(destination))
                        }
                        (Function::PriResetLinkStates, true) => {
                            reasons.push(Ignored::ResetWithFcv(destination))
                        }
                        (Function::PriConfirmedUserData, false) => {
                            reasons.push(Ignored::ConfirmedWithoutFcv(destination))
                        }
                        (Function::PriRequestLinkStatus, true) => {
                            reasons.push(Ignored::LinkStatusWithFcv(destination))
                        }
                        // a broadcast link test is ignored as a broadcast function
                        (Function::PriTestLinkStates, false)
                            if matches!(destination, Destination::Station(_)) =>
                        {
                            reasons.push(Ignored::TestLinkWithoutFcv(destination))
                        }
                        _ => {}
                    }
                }
                if let function @ (Function::SecAck
                | Function::SecNack
                | Function::SecNotSupported
                | Function::Unknown(_)) = control.func
                {
                    reasons.push(Ignored::Function(function));
                }

                let (Some(source), Some(destination), true) =
                    (source, destination, reasons.is_empty())
                else {
                    return Expected::ignored(reasons);
                };
                let info = |frame_type| Some(FrameInfo::new(source, destination, frame_type, addr));
                // the local address the frame's link state and reply belong to: where it was
                // sent, or for a broadcast, the only one there is
                let entry = match destination {
                    Destination::Station(x) => Some(x),
                    Destination::Broadcast(_) => match setup.locals[..] {
                        [only] => Some(only.address),
                        _ => None,
                    },
                };

                match (control.func, entry) {
                    (Function::PriUnconfirmedUserData, _) => Expected {
                        info: info(FrameType::Data),
                        reply: None,
                        reasons,
                    },
                    (Function::PriResetLinkStates, Some(local)) => {
                        self.states.insert(
                            local,
                            State::Reset {
                                owner: source,
                                expected_fcb: true,
                            },
                        );
                        Expected {
                            info: None,
                            reply: Some((local, source, Function::SecAck)),
                            reasons,
                        }
                    }
                    (Function::PriConfirmedUserData, Some(local)) => {
                        let reply = match destination {
                            Destination::Station(_) => Some((local, source, Function::SecAck)),
                            Destination::Broadcast(_) => None,
                        };
                        match self.take_fcb(local, source, control.fcb) {
                            Some(true) => Expected {
                                info: info(FrameType::Data),
                                reply,
                                reasons,
                            },
                            Some(false) => Expected {
                                info: None,
                                reply,
                                reasons: vec![Ignored::RepeatedFcb(destination)],
                            },
                            None => Expected::ignored(vec![Ignored::NotReset(
                                control.func,
                                destination,
                            )]),
                        }
                    }
                    (Function::PriConfirmedUserData, None) => {
                        Expected::ignored(vec![Ignored::ConfirmedBroadcast])
                    }
                    // like confirmed user data, but a repeat is acknowledged again
                    (Function::PriTestLinkStates, Some(local)) => {
                        match self.take_fcb(local, source, control.fcb) {
                            Some(_) => Expected {
                                info: None,
                                reply: Some((local, source, Function::SecAck)),
                                reasons,
                            },
                            None => Expected::ignored(vec![Ignored::NotReset(
                                control.func,
                                destination,
                            )]),
                        }
                    }
                    (Function::PriRequestLinkStatus, Some(local)) => Expected {
                        info: info(FrameType::Message(LinkLayerMessageType::LinkStatusRequest)),
                        reply: Some((local, source, Function::SecLinkStatus)),
                        reasons,
                    },
                    (Function::SecLinkStatus, _) => Expected {
                        info: info(FrameType::Message(LinkLayerMessageType::LinkStatusResponse)),
                        reply: None,
                        reasons,
                    },
                    // a broadcast of any other function was ignored above
                    (
                        Function::PriResetLinkStates
                        | Function::PriRequestLinkStatus
                        | Function::PriTestLinkStates,
                        None,
                    )
                    | (
                        Function::SecAck
                        | Function::SecNack
                        | Function::SecNotSupported
                        | Function::Unknown(_),
                        _,
                    ) => Expected::ignored(reasons),
                }
            }
        }

        /// process a frame, checking that a reply's header carries the layer's DIR bit and comes
        /// from the address the reply names
        fn outcome(
            layer: &mut Layer,
            setup: &Setup,
            header: Header,
            addr: PhysAddr,
        ) -> Result<Outcome, TestCaseError> {
            let mut ignored = Vec::new();
            let (info, reply) = layer.process_header(header, addr, |x| ignored.push(x));
            let reply = reply.map(|reply| {
                let to = (reply.source, reply.address, reply.function);
                (to, layer.get_header(reply))
            });
            if let Some(((from, to, function), header)) = reply {
                prop_assert_eq!(
                    header,
                    Header::new(
                        ControlField::new(setup.is_master(), function),
                        to.wrap(),
                        from.wrap(),
                    )
                );
            }
            Ok(Outcome {
                info,
                reply: reply.map(|(to, _)| to),
                ignored,
            })
        }

        /// a master, or an outstation with one to three of the candidate addresses, in any order,
        /// each answering the self address or not
        fn setup() -> impl Strategy<Value = Setup> {
            let outstation = (
                Just(CANDIDATES.to_vec()).prop_shuffle(),
                1..=CANDIDATES.len(),
                prop::collection::vec(prop::bool::weighted(0.4), CANDIDATES.len()),
            )
                .prop_map(|(addresses, len, flags)| {
                    let locals: Vec<_> = addresses.into_iter().zip(flags).take(len).collect();
                    Setup::outstation(&locals)
                });
            prop_oneof![
                1 => Just(Setup::master()),
                3 => outstation,
            ]
        }

        /// a peer, favoring the first so it often sends again after its own reset
        fn peer() -> impl Strategy<Value = EndpointAddress> {
            let [a, b, c] = PEERS;
            prop_oneof![
                3 => Just(a),
                1 => Just(b),
                1 => Just(c),
            ]
        }

        fn broadcast() -> impl Strategy<Value = AnyAddress> {
            prop::sample::select(BROADCASTS.to_vec()).prop_map(AnyAddress::Broadcast)
        }

        fn reserved() -> impl Strategy<Value = AnyAddress> {
            prop::sample::select(RESERVED.to_vec()).prop_map(AnyAddress::Reserved)
        }

        fn source() -> impl Strategy<Value = AnyAddress> {
            prop_oneof![
                24 => peer().prop_map(|x| x.wrap()),
                1 => Just(AnyAddress::SelfAddress),
                1 => broadcast(),
                1 => reserved(),
            ]
        }

        fn destination() -> impl Strategy<Value = To> {
            prop_oneof![
                16 => (0..CANDIDATES.len()).prop_map(To::Local),
                2 => prop::sample::select(CANDIDATES.to_vec()).prop_map(|x| To::Other(x.wrap())),
                2 => Just(To::Other(AnyAddress::SelfAddress)),
                3 => broadcast().prop_map(To::Other),
                1 => reserved().prop_map(To::Other),
                1 => prop_oneof![Just(OTHER), Just(MASTER), peer()]
                    .prop_map(|x| To::Other(x.wrap())),
            ]
        }

        fn function() -> impl Strategy<Value = Function> {
            prop_oneof![
                6 => Just(Function::PriResetLinkStates),
                12 => Just(Function::PriConfirmedUserData),
                2 => Just(Function::PriUnconfirmedUserData),
                2 => Just(Function::PriRequestLinkStatus),
                4 => Just(Function::PriTestLinkStates),
                1 => Just(Function::SecLinkStatus),
                1 => prop::sample::select(IGNORED_FUNCTIONS.to_vec()),
            ]
        }

        fn phys_addr() -> impl Strategy<Value = PhysAddr> {
            prop_oneof![
                Just(PhysAddr::NONE),
                Just(PhysAddr::from(SocketAddr::from((
                    Ipv4Addr::LOCALHOST,
                    20000
                )))),
            ]
        }

        /// a function and an FCV bit that is mostly, but not always, the one the function needs
        fn function_and_fcv() -> impl Strategy<Value = (Function, bool)> {
            (function(), prop::bool::weighted(0.15))
                .prop_map(|(func, wrong)| (func, needs_fcv(func) != wrong))
        }

        /// a frame, mostly from the other type of endpoint, with arbitrary FCB
        fn op() -> impl Strategy<Value = Op> {
            let frame = (
                prop::bool::weighted(0.1),
                function_and_fcv(),
                any::<bool>(),
                destination(),
                source(),
                phys_addr(),
            )
                .prop_map(
                    |(same_type, (func, fcv), fcb, destination, source, addr)| Frame {
                        same_type,
                        func,
                        fcb,
                        fcv,
                        destination,
                        source,
                        addr,
                    },
                )
                .prop_map(Op::Frame);
            prop_oneof![
                30 => frame,
                1 => Just(Op::EndSession),
            ]
        }

        /// Run `ops` through the layer of `setup`, checking each frame's outcome against the model
        fn check<I: IntoIterator<Item = Op>>(setup: &Setup, ops: I) -> Result<(), TestCaseError> {
            let mut layer = setup.layer();
            let mut model = Model::new(setup);
            for (step, op) in ops.into_iter().enumerate() {
                match op {
                    Op::Frame(frame) => {
                        let (header, addr) = (frame.header(setup), frame.addr);
                        let expected = model.step(setup, header, addr);
                        let actual = outcome(&mut layer, setup, header, addr)?;
                        prop_assert!(
                            expected.accepts(&actual),
                            "step {}: {:?}\nexpected {:?}\nactual {:?}",
                            step,
                            header,
                            expected,
                            actual
                        );
                    }
                    Op::EndSession => {
                        layer.reset(None);
                        model.reset();
                    }
                }
            }
            Ok(())
        }

        proptest! {
            #![proptest_config(crate::util::test_support::proptest_config(128))]

            /// Delivery, replies and ignore reasons follow a model in which each local address
            /// has its own secondary state, owned by the peer whose reset was last accepted, and
            /// frames that fail any check leave every state unchanged
            #[test]
            fn frames_follow_the_per_address_secondary_state_model(
                setup in setup(),
                ops in prop::collection::vec(op(), 1..=64),
            ) {
                check(&setup, ops)?;
            }
        }

        /// Run `ops` through a layer of each setup, checking each frame's outcome against the
        /// model
        fn check_each_setup(ops: &[Op]) {
            for setup in setups() {
                if let Err(err) = check(&setup, ops.iter().copied()) {
                    panic!("{setup:?}: {err}");
                }
            }
        }

        /// the primary functions a peer sends
        const REQUESTS: [Function; 5] = [
            Function::PriUnconfirmedUserData,
            Function::PriResetLinkStates,
            Function::PriConfirmedUserData,
            Function::PriRequestLinkStatus,
            Function::PriTestLinkStates,
        ];

        fn reset(peer: EndpointAddress) -> Op {
            Op::Frame(Frame::new(Function::PriResetLinkStates, peer))
        }

        fn confirmed_data(peer: EndpointAddress, fcb: bool) -> Op {
            Op::Frame(Frame::new(Function::PriConfirmedUserData, peer).fcb(fcb))
        }

        /// `frames` after the first peer resets the link and sends one confirmed frame, then the
        /// next confirmed frame it sends, so a frame that changed the secondary state shows in
        /// that last one
        fn between_owner_frames<I: IntoIterator<Item = Frame>>(frames: I) -> Vec<Op> {
            let [a, _, _] = PEERS;
            let mut ops = vec![reset(a), confirmed_data(a, true)];
            ops.extend(frames.into_iter().map(Op::Frame));
            ops.push(confirmed_data(a, false));
            ops
        }

        /// Confirmed user data is ignored until the link is reset, then delivered and acked once
        /// per FCB toggle, and needs a new reset after the session ends
        #[test]
        fn confirmed_user_data_is_delivered_after_reset() {
            let [a, _, _] = PEERS;
            check_each_setup(&[
                confirmed_data(a, true),
                reset(a),
                confirmed_data(a, true),
                confirmed_data(a, true),
                confirmed_data(a, false),
                Op::EndSession,
                confirmed_data(a, true),
            ]);
        }

        /// Only the peer that last reset the link may send confirmed user data, and another
        /// peer's frames leave the owner's FCB unchanged
        #[test]
        fn secondary_state_is_owned_by_the_last_peer_to_reset_it() {
            let [a, b, _] = PEERS;
            check_each_setup(&[
                reset(a),
                confirmed_data(a, true),
                confirmed_data(b, false),
                confirmed_data(a, false),
                confirmed_data(b, true),
                confirmed_data(a, true),
                confirmed_data(a, true),
                reset(b),
                confirmed_data(a, true),
                confirmed_data(b, true),
                confirmed_data(b, true),
            ]);
        }

        /// Each local address has its own secondary state: a reset to one lets nothing through to
        /// another, the FCB of one doesn't move with the other's, and a session's end resets them
        /// all
        #[test]
        fn each_local_address_has_its_own_secondary_state() {
            let [a, _, _] = PEERS;
            let to = |index, fcb| {
                Op::Frame(
                    Frame::new(Function::PriConfirmedUserData, a)
                        .fcb(fcb)
                        .to_local(index),
                )
            };
            let reset_to =
                |index| Op::Frame(Frame::new(Function::PriResetLinkStates, a).to_local(index));
            check_each_setup(&[
                reset_to(0),
                to(1, true),
                to(0, true),
                reset_to(1),
                to(1, true),
                to(0, false),
                to(1, false),
                to(2, true),
                Op::EndSession,
                to(0, true),
                to(1, true),
                to(2, true),
            ]);
        }

        /// Unconfirmed user data, link status requests and link status responses are passed up
        #[test]
        fn user_data_and_link_status_are_passed_up() {
            let [a, _, _] = PEERS;
            check_each_setup(
                &[
                    Function::PriUnconfirmedUserData,
                    Function::PriRequestLinkStatus,
                    Function::SecLinkStatus,
                ]
                .map(|func| Op::Frame(Frame::new(func, a))),
            );
        }

        /// Frames from the same type of endpoint are dropped without a reason
        #[test]
        fn frames_from_the_same_type_of_endpoint_are_dropped() {
            let [a, _, _] = PEERS;
            let frames = REQUESTS.map(|func| Frame::new(func, a).same_type());
            check_each_setup(&between_owner_frames(
                frames
                    .into_iter()
                    .chain(frames.map(|x| x.to(AnyAddress::SelfAddress))),
            ));
        }

        /// Only an outstation with a local address that answers the self address accepts frames
        /// sent to it, and the first such address answers it, from its own address
        #[test]
        fn frames_sent_to_the_self_address() {
            let [a, _, _] = PEERS;
            check_each_setup(&between_owner_frames(
                [
                    Frame::new(Function::PriUnconfirmedUserData, a),
                    Frame::new(Function::PriConfirmedUserData, a),
                    Frame::new(Function::PriRequestLinkStatus, a),
                    Frame::new(Function::PriResetLinkStates, a),
                    Frame::new(Function::PriConfirmedUserData, a).fcb(true),
                ]
                .map(|x| x.to(AnyAddress::SelfAddress)),
            ));
        }

        #[test]
        fn frames_from_the_self_address_are_ignored() {
            let [a, _, _] = PEERS;
            check_each_setup(&between_owner_frames(
                REQUESTS.map(|func| Frame::new(func, a).from(AnyAddress::SelfAddress)),
            ));
        }

        /// A master ignores broadcasts; an outstation passes up broadcast user data with its mode
        /// and without a reply, confirmed user data only when it has one local address, and
        /// ignores other broadcast functions
        #[test]
        fn broadcasts() {
            let [a, _, _] = PEERS;
            let mut fcb = false;
            let frames = BROADCASTS.map(|mode| {
                let to = AnyAddress::Broadcast(mode);
                let frames = REQUESTS.map(|func| Frame::new(func, a).fcb(fcb).to(to));
                fcb = !fcb;
                // a broadcast that also lacks its FCV bit
                let without_fcv = Frame::new(Function::PriTestLinkStates, a).fcv(false).to(to);
                frames.into_iter().chain([without_fcv])
            });
            check_each_setup(&between_owner_frames(frames.into_iter().flatten()));
        }

        #[test]
        fn frames_with_the_wrong_fcv_bit_are_ignored() {
            let [a, _, _] = PEERS;
            check_each_setup(&between_owner_frames(
                REQUESTS.map(|func| Frame::new(func, a).fcv(!needs_fcv(func))),
            ));
        }

        #[test]
        fn frames_to_reserved_addresses_are_ignored() {
            let [a, _, _] = PEERS;
            for address in RESERVED {
                assert_eq!(AnyAddress::from(address), AnyAddress::Reserved(address));
            }
            check_each_setup(&between_owner_frames(RESERVED.into_iter().flat_map(
                |address| REQUESTS.map(|func| Frame::new(func, a).to(AnyAddress::from(address))),
            )));
        }

        /// Frames with a function the link layer doesn't act on are ignored whatever their FCB and
        /// FCV bits
        #[test]
        fn frames_with_functions_the_layer_does_not_act_on_are_ignored() {
            let [a, _, _] = PEERS;
            check_each_setup(&between_owner_frames(
                IGNORED_FUNCTIONS.into_iter().flat_map(|func| {
                    [(false, false), (false, true), (true, true)]
                        .map(|(fcb, fcv)| Frame::new(func, a).fcb(fcb).fcv(fcv))
                }),
            ));
        }

        fn confirmed_from(setup: &Setup, source: EndpointAddress, fcb: bool) -> Header {
            Frame::new(Function::PriConfirmedUserData, source)
                .fcb(fcb)
                .header(setup)
        }

        fn reset_from(setup: &Setup, source: EndpointAddress) -> Header {
            Frame::new(Function::PriResetLinkStates, source).header(setup)
        }

        fn data(source: EndpointAddress, destination: EndpointAddress) -> FrameInfo {
            FrameInfo::new(
                source,
                Destination::Station(destination),
                FrameType::Data,
                PhysAddr::NONE,
            )
        }

        /// The model rejects data from a peer that no longer owns the link, a redelivered
        /// repeat, and a reply from the wrong address, and leaves the state alone for a frame that
        /// fails a check
        #[test]
        fn model_rejects_a_second_owner_and_a_redelivered_repeat() {
            let setup = Setup::outstation(&[(OUTSTATION, false)]);
            let [a, b, _] = PEERS;
            let mut model = Model::new(&setup);
            for source in [a, b] {
                let expected = model.step(&setup, reset_from(&setup, source), PhysAddr::NONE);
                assert_eq!(expected.reply, Some((OUTSTATION, source, Function::SecAck)));
            }

            // `a` reset the link earlier, but `b` owns it now
            let expected = model.step(&setup, confirmed_from(&setup, a, true), PhysAddr::NONE);
            let delivered = Outcome {
                info: Some(data(a, OUTSTATION)),
                reply: Some((OUTSTATION, a, Function::SecAck)),
                ignored: Vec::new(),
            };
            assert!(!expected.accepts(&delivered));
            assert!(expected.accepts(&Outcome {
                info: None,
                reply: None,
                ignored: vec![Ignored::NotReset(
                    Function::PriConfirmedUserData,
                    Destination::Station(OUTSTATION),
                )],
            }));

            // the owner's repeat is acked but not delivered again, and an ack from another
            // address isn't accepted
            let expected = model.step(&setup, confirmed_from(&setup, b, true), PhysAddr::NONE);
            assert!(!expected.accepts(&Outcome {
                info: Some(data(b, OUTSTATION)),
                reply: Some((OTHER, b, Function::SecAck)),
                ignored: Vec::new(),
            }));
            assert!(expected.accepts(&Outcome {
                info: Some(data(b, OUTSTATION)),
                reply: Some((OUTSTATION, b, Function::SecAck)),
                ignored: Vec::new(),
            }));
            let expected = model.step(&setup, confirmed_from(&setup, b, true), PhysAddr::NONE);
            assert!(!expected.accepts(&Outcome {
                info: Some(data(b, OUTSTATION)),
                reply: Some((OUTSTATION, b, Function::SecAck)),
                ignored: Vec::new(),
            }));
            assert!(expected.accepts(&Outcome {
                info: None,
                reply: Some((OUTSTATION, b, Function::SecAck)),
                ignored: vec![Ignored::RepeatedFcb(Destination::Station(OUTSTATION))],
            }));

            // a frame failing two checks may report either
            let mut header = reset_from(&setup, a);
            header.control.fcv = true;
            header.destination = OTHER.wrap();
            let expected = model.step(&setup, header, PhysAddr::NONE);
            assert!(expected.accepts(&Outcome {
                info: None,
                reply: None,
                ignored: vec![Ignored::OtherDestination(OTHER)],
            }));
            let mut header = reset_from(&setup, a);
            header.control.fcv = true;
            header.source = AnyAddress::SelfAddress;
            let expected = model.step(&setup, header, PhysAddr::NONE);
            for reason in [
                Ignored::ResetWithFcv(Destination::Station(OUTSTATION)),
                Ignored::UnknownSource(AnyAddress::SelfAddress),
            ] {
                assert!(expected.accepts(&Outcome {
                    info: None,
                    reply: None,
                    ignored: vec![reason],
                }));
            }
            assert_eq!(
                model.states[&OUTSTATION],
                State::Reset {
                    owner: b,
                    expected_fcb: false
                }
            );
        }
    }
}
