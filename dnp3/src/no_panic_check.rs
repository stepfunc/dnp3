// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Links the application parsers, the master's extraction, the transport assembler, the link
//! frame reader (its read space and the checked count of bytes read into it, with any count),
//! the link layer's header processing, the receive step that joins them and the outstation's read
//! arm over it into the test binary with input the compiler can't know, so that every function marked `no_panic`, here or
//! in the crate, is checked for every input. The link fails if the optimizer can't remove every
//! path to a panic from one of them. The receive step's diagnostics go to a closure that hands
//! them to `black_box`, so `tracing` isn't checked.
//!
//! Built by the `no-panic` CI job with `--cfg dnp3_no_panic`, in release with LTO and one
//! codegen unit, which the optimizer needs to see through calls into other crates. The
//! [`encode`] module does the same for the encoders, [`queue`] for the bounded queue, and
//! [`respond`] for the outstation's selection and writing of responses; [`format_rfc3339`]
//! checks the RFC 3339 UTC timestamp formatter for any `u64` millisecond count.

mod encode;
mod queue;
mod respond;

use std::hint::black_box;

use scursor::ReadCursor;

use crate::app::attr::{AnyAttribute, AttrValue, Attribute, KnownAttribute};
use crate::app::measurement::*;
use crate::app::parse::options::ParseOptions;
use crate::app::parse::parser::{HeaderCollection, ParsedFragment};
use crate::link::header::{
    AnyAddress, BroadcastConfirmMode, ControlField, FrameInfo, FrameType, Header as LinkHeader,
};
use crate::link::layer::Layer;
use crate::link::parser::{FramePayload, Parser};
use crate::link::reader::{Reader, Step};
use crate::link::{EndpointAddress, LinkConfig, LinkErrorMode, LinkRole};
use crate::master::extract::{extract_header, Extracted, ProcessableResponse};
use crate::master::{HeaderInfo, ReadHandler};
use crate::phys::PhysAddr;
use crate::transport::real::assembler::Assembler;
use crate::transport::real::header::Header;
use crate::transport::real::reader::{
    Next, Reader as TransportReader, ReceiveConfig, ReceiveStep, Receiver,
};
use crate::transport::TransportRead;

/// the bytes of the file named by `DNP3_NO_PANIC_INPUT`, which the compiler can't know
fn input() -> Vec<u8> {
    match std::env::var_os("DNP3_NO_PANIC_INPUT") {
        Some(path) => std::fs::read(path).unwrap_or_default(),
        None => Vec::new(),
    }
}

/// Values drawn from the input in order, zero once it runs out
struct Source<'a>(&'a [u8]);

impl<'a> Source<'a> {
    fn u8(&mut self) -> u8 {
        match self.0 {
            [first, rest @ ..] => {
                self.0 = rest;
                *first
            }
            [] => 0,
        }
    }

    fn bool(&mut self) -> bool {
        self.u8() & 0x01 != 0
    }

    fn u16(&mut self) -> u16 {
        u16::from_le_bytes([self.u8(), self.u8()])
    }

    fn u32(&mut self) -> u32 {
        u32::from_le_bytes([self.u8(), self.u8(), self.u8(), self.u8()])
    }

    fn u64(&mut self) -> u64 {
        u64::from_le_bytes([
            self.u8(),
            self.u8(),
            self.u8(),
            self.u8(),
            self.u8(),
            self.u8(),
            self.u8(),
            self.u8(),
        ])
    }

    /// a length from 0 to 16 MiB
    fn len(&mut self) -> usize {
        let len = u32::from_le_bytes([self.u8(), self.u8(), self.u8(), 0]);
        usize::try_from(len).unwrap_or(0)
    }

    /// the next `len` bytes, or all that are left
    fn take(&mut self, len: usize) -> &'a [u8] {
        let (taken, rest) = self.0.split_at_checked(len).unwrap_or((self.0, &[]));
        self.0 = rest;
        taken
    }

    fn bytes(&mut self) -> Vec<u8> {
        let len = self.len();
        (0..len).map(|_| self.u8()).collect()
    }

    fn string(&mut self) -> String {
        String::from_utf8_lossy(&self.bytes()).into_owned()
    }

    fn many<T>(&mut self, mut item: impl FnMut(&mut Self) -> T) -> Vec<T> {
        let len = self.len();
        (0..len).map(|_| item(self)).collect()
    }

    /// one of `all`, which isn't empty
    fn pick<T: Copy>(&mut self, all: &[T]) -> T {
        let index = usize::from(self.u8()).checked_rem(all.len()).unwrap_or(0);
        all[index]
    }

    /// an output buffer of 0 bytes to 16 MiB
    fn buffer(&mut self) -> Vec<u8> {
        vec![0; self.len()]
    }
}

/// a handler that reads every value it's given
struct Drain;

fn drain<T>(iter: &mut dyn Iterator<Item = T>) {
    for x in iter {
        black_box(x);
    }
}

impl ReadHandler for Drain {
    fn handle_binary_input(
        &mut self,
        _: HeaderInfo,
        iter: &mut dyn Iterator<Item = (BinaryInput, u16)>,
    ) {
        drain(iter)
    }

    fn handle_double_bit_binary_input(
        &mut self,
        _: HeaderInfo,
        iter: &mut dyn Iterator<Item = (DoubleBitBinaryInput, u16)>,
    ) {
        drain(iter)
    }

    fn handle_binary_output_status(
        &mut self,
        _: HeaderInfo,
        iter: &mut dyn Iterator<Item = (BinaryOutputStatus, u16)>,
    ) {
        drain(iter)
    }

    fn handle_counter(&mut self, _: HeaderInfo, iter: &mut dyn Iterator<Item = (Counter, u16)>) {
        drain(iter)
    }

    fn handle_frozen_counter(
        &mut self,
        _: HeaderInfo,
        iter: &mut dyn Iterator<Item = (FrozenCounter, u16)>,
    ) {
        drain(iter)
    }

    fn handle_analog_input(
        &mut self,
        _: HeaderInfo,
        iter: &mut dyn Iterator<Item = (AnalogInput, u16)>,
    ) {
        drain(iter)
    }

    fn handle_frozen_analog_input(
        &mut self,
        _: HeaderInfo,
        iter: &mut dyn Iterator<Item = (FrozenAnalogInput, u16)>,
    ) {
        drain(iter)
    }

    fn handle_analog_input_dead_band(
        &mut self,
        _: HeaderInfo,
        iter: &mut dyn Iterator<Item = (AnalogInputDeadBand, u16)>,
    ) {
        drain(iter)
    }

    fn handle_analog_output_status(
        &mut self,
        _: HeaderInfo,
        iter: &mut dyn Iterator<Item = (AnalogOutputStatus, u16)>,
    ) {
        drain(iter)
    }

    fn handle_analog_output_command_event(
        &mut self,
        _: HeaderInfo,
        iter: &mut dyn Iterator<Item = (AnalogOutputCommandEvent, u16)>,
    ) {
        drain(iter)
    }

    fn handle_binary_output_command_event(
        &mut self,
        _: HeaderInfo,
        iter: &mut dyn Iterator<Item = (BinaryOutputCommandEvent, u16)>,
    ) {
        drain(iter)
    }

    fn handle_unsigned_integer(
        &mut self,
        _: HeaderInfo,
        iter: &mut dyn Iterator<Item = (UnsignedInteger, u16)>,
    ) {
        drain(iter)
    }

    fn handle_octet_string<'a>(
        &mut self,
        _: HeaderInfo,
        iter: &'a mut dyn Iterator<Item = (&'a [u8], u16)>,
    ) {
        drain(iter)
    }

    fn handle_device_attribute(&mut self, _: HeaderInfo, attr: AnyAttribute) {
        match attr {
            AnyAttribute::Known(KnownAttribute::AttributeList(_, list))
            | AnyAttribute::Other(Attribute {
                value: AttrValue::AttrList(list),
                ..
            }) => drain(&mut list.iter()),
            other => {
                black_box(other);
            }
        }
    }

    fn handle_abs_time(&mut self, _: HeaderInfo, time: crate::app::Timestamp) {
        black_box(time);
    }
}

/// the master's extraction of every header in a response
#[no_panic::no_panic]
fn extract(objects: HeaderCollection) {
    let mut cto = None;
    for header in objects.iter() {
        if let Extracted::Cto(x) = extract_header(&header, cto, &mut Drain) {
            cto = x;
        }
    }
}

/// the master's check that it can process a response
#[no_panic::no_panic]
fn validate(objects: HeaderCollection) -> bool {
    ProcessableResponse::new(Ok(objects)).is_ok()
}

/// one segment given to the transport assembler, returning the length of a completed fragment
#[no_panic::no_panic]
fn assemble(assembler: &mut Assembler, info: FrameInfo, segment: &[u8]) -> usize {
    if let [transport, data @ ..] = segment {
        let header = Header::from_u8(*transport);
        assembler.assemble(info, header, data, |_| {});
        let peeked = assembler.peek().map_or(0, |fragment| fragment.data.len());
        return assembler
            .pop()
            .map_or(peeked, |fragment| fragment.data.len());
    }
    0
}

/// no physical address, or a UDP address, chosen by bits 2 to 7
fn phys_addr(flags: u8) -> PhysAddr {
    if flags & 0x04 == 0 {
        PhysAddr::NONE
    } else {
        PhysAddr::from(std::net::SocketAddr::from((
            [127, 0, 0, 1],
            u16::from(flags >> 3),
        )))
    }
}

/// the link layer's processing of one frame header, and the reply it formats
#[no_panic::no_panic]
fn process_link_header(layer: &mut Layer, header: LinkHeader, addr: PhysAddr) -> usize {
    let (info, reply) = layer.process_header(header, addr, |_| {});
    black_box(info);
    match reply {
        Some(reply) => {
            let header = layer.get_header(reply);
            Layer::format_reply(header).len()
        }
        None => 0,
    }
}

/// a link layer configured from the input, given frame headers from the input
fn link_headers(data: &[u8]) {
    let [config, local_0, local_1, headers @ ..] = data else {
        return;
    };
    let mut data = headers;
    let role = if config & 0x01 == 0 {
        LinkRole::Master
    } else if config & 0x02 == 0 {
        LinkRole::Outstation {
            self_address: false,
        }
    } else {
        LinkRole::Outstation { self_address: true }
    };
    let mut layer = Layer::new(
        LinkConfig::stream(LinkErrorMode::Discard),
        2048,
        role,
        EndpointAddress::raw(u16::from_le_bytes([*local_0, *local_1])),
    );
    while let [control, dest_0, dest_1, source_0, source_1, flags, rest @ ..] = data {
        let header = LinkHeader::new(
            ControlField::from(*control),
            AnyAddress::from(u16::from_le_bytes([*dest_0, *dest_1])),
            AnyAddress::from(u16::from_le_bytes([*source_0, *source_1])),
        );
        black_box(process_link_header(&mut layer, header, phys_addr(*flags)));
        data = rest;
    }
}

/// one simulated read into the frame reader, from a stream or a datagram socket, of `chunk`
/// with a count and source from the input, returning whether the count was accepted
#[no_panic::no_panic]
fn link_receive(reader: &mut Reader, read: &Read) -> bool {
    let Ok(space) = reader.read_space(read.datagram_socket) else {
        return false;
    };
    for (dest, src) in space.iter_mut().zip(read.chunk) {
        *dest = *src;
    }
    reader.received(read.count, read.source).is_ok()
}

/// the frame reader's processing of the data it holds, returning the frames it found
#[no_panic::no_panic]
fn link_frames(reader: &mut Reader, payload: &mut FramePayload) -> usize {
    let mut frames: usize = 0;
    while let Ok(Step::Frame(header)) = reader.step(payload) {
        black_box((header, payload.get().len()));
        frames = frames.saturating_add(1);
    }
    frames
}

/// A simulated read: the bytes copied into the space, and the count and source reported for
/// them, which may not match
struct Read<'a> {
    datagram_socket: bool,
    chunk: &'a [u8],
    count: usize,
    source: PhysAddr,
}

/// Reads drawn from the input: each a flags byte, a length and that many bytes, and with bit 0
/// of the flags an independent count of eight bytes, including any `usize`
fn reads(data: &[u8], datagram_socket: bool) -> impl Iterator<Item = Read<'_>> {
    let mut source = Source(data);
    std::iter::from_fn(move || {
        if source.0.is_empty() {
            return None;
        }
        let flags = source.u8();
        let length = usize::from(source.u8());
        let chunk = source.take(length);
        let count = if flags & 0x01 == 0 {
            chunk.len()
        } else {
            usize::try_from(source.u64()).unwrap_or(usize::MAX)
        };
        Some(Read {
            datagram_socket,
            chunk,
            count,
            source: phys_addr(flags),
        })
    })
}

/// the link read mode and error mode chosen by bits 0 and 1 of `config`
fn link_config(config: u8) -> LinkConfig {
    let error_mode = if config & 0x01 == 0 {
        LinkErrorMode::Discard
    } else {
        LinkErrorMode::Close
    };
    if config & 0x02 == 0 {
        LinkConfig::stream(error_mode)
    } else {
        LinkConfig::datagram(error_mode)
    }
}

/// a frame reader configured from the input, given reads from the input
fn link_reader(data: &[u8]) {
    let [config, size, rest @ ..] = data else {
        return;
    };
    let mut reader = Reader::new(link_config(*config), usize::from(*size).saturating_mul(16));
    let mut payload = FramePayload::new();
    for read in reads(rest, config & 0x04 != 0) {
        black_box(link_receive(&mut reader, &read));
        black_box(link_frames(&mut reader, &mut payload));
    }
}

/// The receive step over the frames read so far, until it lends space for a read, which takes
/// `read`; replies are dropped and input is taken. Returns whether the read was accepted.
#[no_panic::no_panic]
fn receive(reader: &mut TransportReader, read: &Read) -> bool {
    loop {
        match reader.step(read.datagram_socket, |event| {
            black_box(event);
        }) {
            Next::Reply(reply) => {
                black_box(reply);
            }
            Next::Input => {
                black_box(reader.pop().is_some());
            }
            Next::Read(space) => {
                for (dest, src) in space.iter_mut().zip(read.chunk) {
                    *dest = *src;
                }
                return reader.received(read.count, read.source).is_ok();
            }
            Next::Close(err) => {
                black_box(err);
                return false;
            }
        }
    }
}

/// a transport reader configured from the input, given reads from the input
fn receive_steps(data: &[u8]) {
    let [config, size, local_0, local_1, rest @ ..] = data else {
        return;
    };
    let role = if config & 0x08 == 0 {
        LinkRole::Master
    } else {
        LinkRole::Outstation {
            self_address: config & 0x10 != 0,
        }
    };
    let mut reader = TransportReader::new(
        link_config(*config),
        role,
        EndpointAddress::raw(u16::from_le_bytes([*local_0, *local_1])),
        usize::from(*size).saturating_mul(16),
    );
    for read in reads(rest, config & 0x04 != 0) {
        black_box(receive(&mut reader, &read));
    }
}

/// The outstation's read arm over the frames read so far, until it lends space for a read, which
/// takes `read`; replies are written and input is taken. Returns whether the read was accepted.
#[no_panic::no_panic]
fn read_arm(receiver: &mut Receiver, read: &Read) -> bool {
    loop {
        match receiver.step(|event| {
            black_box(event);
        }) {
            ReceiveStep::Reply(reply) => {
                black_box((reply, receiver.source()));
                receiver.reply_written();
            }
            ReceiveStep::Input => {
                black_box(receiver.pop().is_some());
            }
            ReceiveStep::Read => {
                for (dest, src) in receiver.space().iter_mut().zip(read.chunk) {
                    *dest = *src;
                }
                return receiver.received(read.count, read.source).is_ok();
            }
            ReceiveStep::Close(err) => {
                black_box(err);
                return false;
            }
        }
    }
}

/// an outstation's read arm configured from the input, given reads from the input
fn read_arm_steps(data: &[u8]) {
    let [config, size, local_0, local_1, rest @ ..] = data else {
        return;
    };
    let datagram_socket = config & 0x04 != 0;
    let link = link_config(*config);
    let receive = if datagram_socket {
        ReceiveConfig::udp(link)
    } else {
        ReceiveConfig::stream(link)
    };
    let mut receiver = Receiver::new(
        receive,
        LinkRole::Outstation {
            self_address: config & 0x10 != 0,
        },
        EndpointAddress::raw(u16::from_le_bytes([*local_0, *local_1])),
        usize::from(*size).saturating_mul(16),
    );
    for read in reads(rest, datagram_socket) {
        black_box(read_arm(&mut receiver, &read));
    }
}

/// segments cut from the input, each with a source, broadcast mode and physical address from
/// the input
fn segments(mut data: &[u8]) {
    let mut assembler = Assembler::new(black_box(2048));
    while let [length, source, flags, rest @ ..] = data {
        let (segment, next) = rest
            .split_at_checked(usize::from(*length).min(rest.len()))
            .unwrap_or((rest, &[]));
        let broadcast = match flags % 4 {
            0 => Some(BroadcastConfirmMode::Optional),
            1 => Some(BroadcastConfirmMode::Mandatory),
            2 => Some(BroadcastConfirmMode::NotRequired),
            _ => None,
        };
        let info = FrameInfo::new(
            EndpointAddress::raw(u16::from(*source)),
            broadcast,
            FrameType::Data,
            phys_addr(*flags),
        );
        black_box(assemble(&mut assembler, info, segment));
        data = next;
    }
}

/// RFC 3339 UTC formatting for any `u64` millisecond timestamp
#[no_panic::no_panic]
fn format_rfc3339(millis: u64) -> usize {
    let formatted = crate::util::rfc3339::FormattedUtcMillis::new(millis);
    black_box(formatted.as_str()).len()
}

#[test]
fn rfc3339_with_unknown_input() {
    let data = black_box(input());
    let mut source = Source(&data);
    black_box(format_rfc3339(source.u64()));
}

#[test]
fn parsers_with_unknown_input() {
    let data = black_box(input());

    segments(&data);
    link_headers(&data);
    link_reader(&data);
    receive_steps(&data);
    read_arm_steps(&data);

    let mut parser = Parser::new(LinkErrorMode::Discard);
    let mut payload = FramePayload::new();
    let mut cursor = ReadCursor::new(&data);
    black_box(parser.parse(&mut cursor, &mut payload).is_ok());

    // both settings of the option, chosen by the input
    let options = ParseOptions {
        parse_zero_length_strings: data.first().is_some_and(|x| x & 0x01 != 0),
    };
    if let Ok(fragment) = ParsedFragment::parse(options, &data) {
        black_box(fragment.to_request().is_ok());
        black_box(fragment.to_response().is_ok());
        if let Ok(objects) = fragment.objects {
            black_box(validate(objects));
            extract(objects);
        }
    }
}
