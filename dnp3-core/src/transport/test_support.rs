// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Frames, a harness over a receiver and delivered items shared by the transport receiver and
//! formatter tests

use std::collections::VecDeque;

use crate::decode::DecodeLevel;
use crate::driver::PhysAddr;
use crate::link::constant::MAX_APP_BYTES_PER_FRAME;
use crate::link::header::{AnyAddress, ControlField, Header};
use crate::link::layer::Local;
use crate::link::test_data;
use crate::link::LinkErrorMode;
use crate::link::{EndpointAddress, LinkRole};
use crate::transport::reader::{ReceiveConfig, ReceiveStep, Receiver};
use crate::transport::writer::{FrameFormatter, Transmission};
use crate::transport::{FragmentAddr, LinkLayerMessageType, Outbound, TransportData};
use crate::util::div_ceil;

pub(super) const MASTER: EndpointAddress = EndpointAddress::raw(1);
pub(super) const OUTSTATION: EndpointAddress = EndpointAddress::raw(1024);

// link control fields without the DIR bit, which `link_header` adds: the function code with the
// PRM bit, and the FCB and FCV bits where named
pub(super) const UNCONFIRMED_USER_DATA: u8 = 0x44;
pub(super) const CONFIRMED_USER_DATA_FCB: u8 = 0x73;
pub(super) const RESET_LINK_STATES: u8 = 0x40;
pub(super) const REQUEST_LINK_STATUS: u8 = 0x49;
pub(super) const ACK: u8 = 0x00;
pub(super) const LINK_STATUS: u8 = 0x0B;

pub(super) fn master() -> Receiver {
    receiver(LinkRole::Master, MASTER)
}

pub(super) fn outstation(self_address: bool) -> Receiver {
    let local = Local {
        address: OUTSTATION,
        self_address,
    };
    receiver_of(LinkRole::Outstation, &[local])
}

/// a receiver of a stream in `role` at `local`, of fragments of up to 2048 bytes
pub(super) fn receiver(role: LinkRole, local: EndpointAddress) -> Receiver {
    receiver_of(role, &[Local::new(local)])
}

/// a receiver of a stream in `role` that answers to `locals`, of fragments of up to 2048 bytes
pub(super) fn receiver_of(role: LinkRole, locals: &[Local]) -> Receiver {
    Receiver::new(
        ReceiveConfig::stream(LinkErrorMode::Close),
        role,
        locals,
        2048,
    )
}

pub(super) fn link_header(
    from_master: bool,
    control: u8,
    destination: AnyAddress,
    source: EndpointAddress,
) -> Header {
    Header::new(
        ControlField::from(if from_master { 0x80 } else { 0 } | control),
        destination,
        source.wrap(),
    )
}

pub(super) fn header_only(
    from_master: bool,
    control: u8,
    destination: AnyAddress,
    source: EndpointAddress,
) -> Vec<u8> {
    test_data::header_only(link_header(from_master, control, destination, source))
}

/// a data frame from the master to the outstation carrying one segment of a fragment
pub(super) fn segment(fir: bool, fin: bool, seq: u8, data: &[u8]) -> Vec<u8> {
    segment_to(OUTSTATION, fir, fin, seq, data)
}

/// a data frame from the master to `destination` carrying one segment of a fragment
pub(super) fn segment_to(
    destination: EndpointAddress,
    fir: bool,
    fin: bool,
    seq: u8,
    data: &[u8],
) -> Vec<u8> {
    let header = link_header(true, UNCONFIRMED_USER_DATA, destination.wrap(), MASTER);
    test_data::data_frame(header, test_data::segment(fir, fin, seq), data)
}

/// a link status request from the master to the outstation
pub(super) fn link_status_request() -> Vec<u8> {
    header_only(true, REQUEST_LINK_STATUS, OUTSTATION.wrap(), MASTER)
}

/// `fragment` to the remote at `link`, with no physical address
pub(super) fn fragment(link: EndpointAddress, fragment: &[u8]) -> Outbound<'_> {
    Outbound::Fragment {
        destination: FragmentAddr {
            link,
            phys: PhysAddr::NONE,
        },
        bytes: fragment,
    }
}

/// a link status request to the remote at `link`, with no physical address
pub(super) fn link_status_request_to(link: EndpointAddress) -> Outbound<'static> {
    Outbound::LinkStatusRequest {
        destination: FragmentAddr {
            link,
            phys: PhysAddr::NONE,
        },
    }
}

/// the frames `formatter` has ready, one after the other, for `outbound`, as an I/O loop writes
/// them, failing once there are more than its bytes can occupy
pub(super) fn frames(
    formatter: &mut FrameFormatter,
    source: EndpointAddress,
    outbound: Outbound<'_>,
) -> Vec<Vec<u8>> {
    let most = match outbound {
        Outbound::Fragment { bytes, .. } => div_ceil::<MAX_APP_BYTES_PER_FRAME>(bytes.len()).max(1),
        Outbound::LinkStatusRequest { .. } => 1,
    };
    let mut tx = Transmission::START;
    let mut frames = Vec::new();
    for _ in 0..most {
        let len = formatter
            .prepare(&mut tx, source, outbound, DecodeLevel::default())
            .unwrap();
        frames.push(formatter.bytes(len).to_vec());
        match tx.written() {
            Some(next) => tx = next,
            None => return frames,
        }
    }
    panic!("the formatter offered more than {most} frames");
}

/// what the reader delivered, with the source of a link-layer message
#[derive(Debug, PartialEq)]
pub(super) enum Item {
    Fragment(Vec<u8>),
    LinkStatusRequest(EndpointAddress),
    LinkStatusResponse(EndpointAddress),
}

impl From<TransportData<'_>> for Item {
    fn from(data: TransportData<'_>) -> Self {
        match data {
            TransportData::Fragment(x) => Item::Fragment(x.data.to_vec()),
            TransportData::LinkLayerMessage(x) => match x.message {
                LinkLayerMessageType::LinkStatusRequest => Item::LinkStatusRequest(x.source),
                LinkLayerMessageType::LinkStatusResponse => Item::LinkStatusResponse(x.source),
            },
        }
    }
}

/// A receiver given bytes as an I/O loop would: each read takes as many of the bytes not yet read
/// as the space holds, or once they've all been read, the next datagram, truncated to the space as
/// most platforms' UDP sockets do; each reply is written at once
pub(super) struct Harness {
    pub(super) receiver: Receiver,
    /// the bytes not yet read
    unread: Vec<u8>,
    /// the datagrams not yet read
    datagrams: VecDeque<Vec<u8>>,
    /// the replies written since the last call to [`Self::writes`]
    writes: Vec<Vec<u8>>,
}

impl Harness {
    pub(super) fn new(receiver: Receiver) -> Self {
        Self {
            receiver,
            unread: Vec::new(),
            datagrams: VecDeque::new(),
            writes: Vec::new(),
        }
    }

    pub(super) fn queue(&mut self, frames: &[Vec<u8>]) {
        self.unread.extend(frames.concat());
    }

    /// Queue `datagrams`, each read whole into the space of one read, or truncated to it
    pub(super) fn queue_datagrams<I: IntoIterator<Item = Vec<u8>>>(&mut self, datagrams: I) {
        self.datagrams.extend(datagrams);
    }

    /// Step the receiver until it has something ready, writing its replies and reading what was
    /// queued, returning true then, or false once it needs bytes none of which are queued
    pub(super) fn read(&mut self) -> bool {
        loop {
            match self.step() {
                ReceiveStep::Reply(reply) => {
                    self.writes.push(reply.to_vec());
                    self.receiver.reply_written();
                }
                ReceiveStep::Input => return true,
                ReceiveStep::Read => return false,
                ReceiveStep::Close(fault) => panic!("the receiver closed the session: {fault}"),
            }
        }
    }

    /// Step the receiver, reading what was queued, until it returns anything but a read with bytes
    /// queued: a reply it returns isn't written
    pub(super) fn step(&mut self) -> ReceiveStep {
        loop {
            let step = self.receiver.step_logged(DecodeLevel::default());
            if step != ReceiveStep::Read || !self.fill() {
                return step;
            }
        }
    }

    /// Read what was queued into the receiver's space, returning false if nothing was
    fn fill(&mut self) -> bool {
        if self.unread.is_empty() {
            let Some(datagram) = self.datagrams.pop_front() else {
                return false;
            };
            let count = copy(self.receiver.space(), &datagram);
            self.receiver.received(count, PhysAddr::NONE).unwrap();
        } else {
            let count = copy(self.receiver.space(), &self.unread);
            self.unread = self.unread[count..].to_vec();
            self.receiver.received(count, PhysAddr::NONE).unwrap();
        }
        true
    }

    pub(super) fn pop(&mut self) -> Option<Item> {
        self.receiver.pop().map(Item::from)
    }

    pub(super) fn peek(&self) -> Option<Item> {
        self.receiver.peek().map(Item::from)
    }

    /// queue the frames, then read until something is available
    pub(super) fn deliver(&mut self, frames: &[Vec<u8>]) -> Option<Item> {
        self.queue(frames);
        if self.read() {
            self.pop()
        } else {
            None
        }
    }

    /// the replies written since the last call
    pub(super) fn writes(&mut self) -> Vec<Vec<u8>> {
        core::mem::take(&mut self.writes)
    }
}

/// Copy as many of `src` into `dest` as fit, returning how many
fn copy(dest: &mut [u8], src: &[u8]) -> usize {
    dest.iter_mut()
        .zip(src)
        .map(|(dest, src)| *dest = *src)
        .count()
}
