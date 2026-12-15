// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Runs a case: builds the channel, applies the operations in sessions, then reads and confirms
//! every event left

use std::cell::RefCell;
use std::future::Future;
use std::pin::pin;
use std::rc::Rc;
use std::slice;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use dnp3_core::app::measurement::{
    AnalogInput, AnalogOutputStatus, BinaryInput, BinaryOutputStatus, Counter, DoubleBit,
    DoubleBitBinaryInput, Flags, FrozenCounter, OctetString, Time,
};
use dnp3_core::driver::{Action, MonotonicTime, Now, PhysAddr, Read, Transmit};
use dnp3_core::outstation::database::{Database, EventMode, Update, UpdateInfo, UpdateOptions};

use super::app::Record;
use super::assembly::{Assembly, Delivered, Head};
use super::case::{
    Case, ChannelCase, Corruption, Header, KnownFunction, Op, Request, SegmentCase, SegmentData,
    SegmentSeq, Station, Value, BROADCAST, MASTER, OTHER_MASTER, SELF_ADDRESS, STATIONS,
};
use super::channel::{
    channel, endpoint, event_class, max_events, select_timeout, self_station, Channel,
    ChannelSession, PointType, POINTS,
};
use super::events::Events;
use super::links::{Links, Owed};
use super::observer::Observer;
use super::requests::{Incoming, Requests};
use crate::wire::{
    could_begin_frame, is_valid_frame, Control, OutFrame, Segmenter, CONFIRM, ENABLE_UNSOLICITED,
    MASTER_USER_DATA, MAX_SEGMENT_DATA, NO_RESPONSE, ONE_VALUE_OVERHEAD, READ, SELECT, START,
};

/// How often the channel may be polled at one instant, besides once for each byte it reads,
/// before it counts as never waiting
const POLLS_PER_INSTANT: usize = 64;

/// The largest fragment the harness sends: the default receive buffer of a channel
const MAX_REQUEST: usize = 2048;

/// The broadcast address whose requests ask for a confirm of the response that reports them
const BROADCAST_CONFIRM: u16 = 0xFFFE;

/// The bytes of a request header: the control field and the function
const REQUEST_HEADER_LENGTH: usize = 2;

/// The lowest address that isn't an endpoint's: reserved, self and broadcast addresses
const FIRST_RESERVED: u16 = 0xFFF0;

/// Run `case` and check every oracle
pub fn run(case: &Case) {
    let record = || {
        let events = Events::new(max_events(&case.channel), !case.application.assign_class);
        Rc::new(RefCell::new(Record::new(events)))
    };
    let records = [record(), record()];
    let mut channel = channel(case, &records);
    let mut harness = Harness::new(case, records);
    let mut ops = case.ops.iter();
    let mut next = Next::Session(None);
    while let Next::Session(master) = next {
        let mut session = channel.begin_session(master.map(endpoint));
        next = harness.run_session(&mut session, master, &mut ops);
    }
    harness.drain(&mut channel);
}

/// The state of a case's run that outlives its sessions
pub(super) struct Harness {
    config: ChannelCase,
    /// the monotonic time, in milliseconds
    millis: u64,
    /// the deadline the channel reported when it last waited
    deadline: Option<MonotonicTime>,
    segmenter: Segmenter,
    /// the sequence of the last request sent with the next sequence
    seq: u8,
    /// what the harness last sent, but for confirms
    last: Option<Sent>,
    observer: Observer,
    /// what each outstation was sent in the session
    requests: Requests,
    /// the fragments the segments sent may complete
    assembly: Assembly,
    /// who last reset each outstation's link
    links: Links,
    /// the solicited and the unsolicited response buffers
    max_response: [usize; 2],
    /// the master the session began with, or `None` for the configured one
    master: Option<u16>,
    /// whether the session has read only whole frames, so the next frame the harness sends is
    /// read as one: no raw bytes since it began that could have left part of a frame unread
    whole_frames: bool,
}

/// What comes after an operation, or after a session
pub(super) enum Next {
    /// the next operation of the session
    Op,
    /// a new session, with this master or the configured one
    Session(Option<u16>),
    /// the drain, as no operations are left
    Drain,
}

/// Frames the harness sent, and the request they carry, if it built one
pub(super) struct Sent {
    frames: Vec<OutFrame>,
    request: Option<SentRequest>,
}

/// A request the harness built
pub(super) struct SentRequest {
    fragment: Vec<u8>,
    destination: u16,
}

/// A request a run may deliver to the outstations: who sent it where, its control field and
/// function, if the fragment is long enough to have them, and its objects, if the harness knows
/// the whole fragment
#[derive(Clone, Debug)]
pub(super) struct Delivery {
    control: Option<Control>,
    function: Option<u8>,
    objects: Option<Vec<u8>>,
    source: u16,
    destination: u16,
}

/// What a run of the channel is for, which decides what it may do
#[derive(Copy, Clone, PartialEq, Eq)]
pub(super) enum RunOf {
    /// requests that may be delivered, whose answers [`Harness::check_answers`] checks
    Request,
    /// anything else: bytes, a confirm, an update, a deadline reached
    Other,
    /// time passing short of the deadline the channel reported, which may bring nothing
    Quiet,
}

impl Delivery {
    /// A request that begins with `head`, and is `fragment` if the harness knows it whole
    fn new(head: &Head, fragment: Option<&[u8]>) -> Self {
        Self {
            control: head.bytes.first().copied().map(Control::from_byte),
            function: head.bytes.get(1).copied(),
            objects: fragment.map(|x| x.get(REQUEST_HEADER_LENGTH..).unwrap_or_default().to_vec()),
            source: head.source,
            destination: head.destination,
        }
    }
}

impl Value {
    /// The type of the points it's a value of
    fn point_type(&self) -> PointType {
        match self {
            Self::Binary { .. } => PointType::Binary,
            Self::DoubleBit { .. } => PointType::DoubleBit,
            Self::BinaryOutput { .. } => PointType::BinaryOutput,
            Self::Counter(_) => PointType::Counter,
            Self::FrozenCounter(_) => PointType::FrozenCounter,
            Self::Analog(_) => PointType::Analog,
            Self::AnalogOutput(_) => PointType::AnalogOutput,
            Self::OctetString(_) => PointType::OctetString,
        }
    }
}

impl SentRequest {
    /// The object headers
    fn objects(&self) -> &[u8] {
        self.fragment.get(2..).unwrap_or_default()
    }
}

impl Harness {
    fn new(case: &Case, records: [Rc<RefCell<Record>>; 2]) -> Self {
        let config = case.channel;
        let max_response = [
            config.solicited_buffer.size().value(),
            config.unsolicited_buffer.size().value(),
        ];
        Self {
            config,
            millis: 0,
            deadline: None,
            segmenter: Segmenter::default(),
            seq: 0,
            last: None,
            max_response,
            observer: Observer::new(
                records,
                max_response,
                config.max_unsolicited_retries.map(usize::from),
                case.application.iin,
                !case.application.assign_class,
            ),
            requests: Requests::new(select_timeout(&config), config.max_controls),
            links: Links::new(self_station(&config)),
            assembly: Assembly::new(config.rx_buffer.size().value()),
            master: None,
            whole_frames: true,
        }
    }

    /// Apply operations to a session with `master`, until one ends it or none are left
    fn run_session(
        &mut self,
        session: &mut ChannelSession<'_>,
        master: Option<u16>,
        ops: &mut slice::Iter<'_, Op>,
    ) -> Next {
        self.begin_session(master);
        if let next @ Next::Session(_) = self.run_idle(session, RunOf::Other) {
            return next;
        }
        for op in ops.by_ref() {
            match self.apply(session, op) {
                Next::Op => {}
                next => return next,
            }
        }
        Next::Drain
    }

    pub(super) fn begin_session(&mut self, master: Option<u16>) {
        self.master = master;
        self.whole_frames = true;
        self.assembly.reset();
        self.links.reset();
        self.observer.begin_session();
        self.requests.begin_session();
    }

    pub(super) fn observer(&self) -> &Observer {
        &self.observer
    }

    /// The master of the session
    fn master_address(&self) -> u16 {
        self.master.unwrap_or(MASTER)
    }

    fn apply(&mut self, session: &mut ChannelSession<'_>, op: &Op) -> Next {
        match op {
            Op::Request(request) => {
                let sent = self.fuzzed_request(request);
                self.send(session, sent)
            }
            Op::Known {
                to,
                function,
                headers,
            } => {
                let sent = self.next_request(function.code(), headers, to.address());
                self.send(session, sent)
            }
            Op::Repeat => match self.last.take() {
                Some(sent) => self.send(session, sent),
                None => Next::Op,
            },
            Op::Again { function } => {
                let Some(last) = self.last.take() else {
                    return Next::Op;
                };
                let Some(request) = &last.request else {
                    self.last = Some(last);
                    return Next::Op;
                };
                let headers = [Header::Raw(request.objects().to_vec())];
                let sent = self.next_request(function.code(), &headers, request.destination);
                self.send(session, sent)
            }
            Op::Confirm {
                station,
                unsolicited,
                other_seq,
            } => {
                let station = station.index();
                let last = self
                    .observer
                    .last_response(station, *unsolicited)
                    .or(self.observer.last_response(station, !*unsolicited))
                    .unwrap_or_default();
                let seq = last.seq.wrapping_add(other_seq.unwrap_or(0));
                self.send_confirm(session, station, Control::confirm(seq, last.uns))
            }
            Op::Bytes(bytes) => {
                if could_begin_frame(bytes) {
                    self.lose_frames();
                }
                // bytes that can't begin a frame hold none
                let owed = self.whole_frames.then(Vec::new);
                self.run(session, bytes, RunOf::Other, owed)
            }
            Op::LinkFrame {
                control,
                to,
                from,
                request,
            } => {
                let source = from.address(self.master_address());
                let destination = to.address();
                let request = request.as_ref().map(|(function, headers)| {
                    let control = Control::request(self.next_seq());
                    self.request(
                        control,
                        function.code(),
                        headers,
                        destination,
                        MAX_SEGMENT_DATA,
                    )
                });
                let segment = request
                    .as_ref()
                    .map(|x| self.segmenter.segment(true, true, None, x.fragment.clone()));
                let frame = OutFrame::new(control.to_byte(), destination, source, segment);
                self.send(
                    session,
                    Sent {
                        frames: vec![frame],
                        request,
                    },
                )
            }
            Op::Segment(segment) => {
                let sent = self.segment(segment);
                self.send(session, sent)
            }
            Op::Corrupt { frame, at, how } => self.corrupt(session, *frame, *at, *how),
            Op::Advance { seconds, millis } => {
                let millis = u64::from(*seconds) * 1000 + u64::from(*millis);
                self.advance(session, millis)
            }
            Op::Update(updates) => {
                for update in updates {
                    let index = u16::from(update.index);
                    self.update(session, update.station, index, &update.value);
                }
                self.run_idle(session, RunOf::Other)
            }
            Op::Scan {
                station,
                first,
                count,
                value,
            } => {
                let spacing = value.point_type().spacing(self.config.contiguous);
                for point in 0..u16::from(*count).min(POINTS) {
                    let index = u16::from(*first) + point * spacing;
                    self.update(session, *station, index, value);
                }
                self.run_idle(session, RunOf::Other)
            }
            Op::NewSession { other_master } => Next::Session(other_master.then_some(OTHER_MASTER)),
        }
    }

    fn fuzzed_request(&mut self, request: &Request) -> Sent {
        let control = Control {
            fir: !request.clear_fir,
            fin: !request.clear_fin,
            con: request.set_con,
            uns: request.set_uns,
            seq: self.seq.wrapping_add(request.seq_offset) & 0x0F,
        };
        let source = if request.from_other_master {
            OTHER_MASTER
        } else {
            MASTER
        };
        let request = self.request(
            control,
            request.function,
            &request.headers,
            request.to.address(),
            MAX_REQUEST,
        );
        self.frames(request, source)
    }

    /// The next sequence of a request
    fn next_seq(&mut self) -> u8 {
        self.seq = self.seq.wrapping_add(1);
        self.seq
    }

    /// A request from the session's master to `destination` with the next sequence
    pub(super) fn next_request(
        &mut self,
        function: u8,
        headers: &[Header],
        destination: u16,
    ) -> Sent {
        let control = Control::request(self.next_seq());
        let request = self.request(control, function, headers, destination, MAX_REQUEST);
        let source = self.master_address();
        self.frames(request, source)
    }

    /// A request with `headers`, cut to `max` bytes
    fn request(
        &self,
        control: Control,
        function: u8,
        headers: &[Header],
        destination: u16,
        max: usize,
    ) -> SentRequest {
        let mut fragment = vec![control.to_byte(), function];
        for header in headers {
            header.encode(&mut fragment);
        }
        fragment.truncate(max);
        SentRequest {
            fragment,
            destination,
        }
    }

    /// `request` from `source`, in frames of unconfirmed user data
    fn frames(&mut self, request: SentRequest, source: u16) -> Sent {
        let frames = self
            .segmenter
            .encode(&request.fragment, request.destination, source);
        Sent {
            frames,
            request: Some(request),
        }
    }

    /// The frame of one segment with a fuzzed transport header
    fn segment(&mut self, case: &SegmentCase) -> Sent {
        let destination = case.to.address();
        let (request, data) = match &case.data {
            SegmentData::Request { function, headers } => {
                let control = Control::request(self.next_seq());
                let request = self.request(
                    control,
                    function.code(),
                    headers,
                    destination,
                    MAX_SEGMENT_DATA,
                );
                let data = request.fragment.clone();
                (Some(request), data)
            }
            SegmentData::Raw(bytes) => (None, bytes[..bytes.len().min(MAX_SEGMENT_DATA)].to_vec()),
        };
        let seq = match case.seq {
            SegmentSeq::Next => None,
            SegmentSeq::Same => Some(self.segmenter.last_seq()),
            SegmentSeq::Other(seq) => Some(seq),
        };
        let segment = self.segmenter.segment(case.fir, case.fin, seq, data);
        let source = case.from.address(self.master_address());
        let frame = OutFrame::new(MASTER_USER_DATA, destination, source, Some(segment));
        Sent {
            frames: vec![frame],
            request,
        }
    }

    /// Send the frames last sent again, with one of them corrupted so the link layer drops it
    fn corrupt(
        &mut self,
        session: &mut ChannelSession<'_>,
        frame: u8,
        at: u8,
        how: Corruption,
    ) -> Next {
        let Some(last) = self.last.take() else {
            return Next::Op;
        };
        let index = usize::from(frame) % last.frames.len();
        let mut bytes = last.frames[index].bytes.clone();
        let at = usize::from(at) % bytes.len();
        match how {
            Corruption::Flip(mask) => bytes[at] ^= if mask == 0 { 0xFF } else { mask },
            Corruption::Shift => {
                bytes.remove(at);
                bytes.push(0);
            }
        }
        if is_valid_frame(&bytes) {
            // still a frame, maybe another one
            self.last = Some(last);
            return Next::Op;
        }
        // the link layer looks for a frame from each byte after an invalid one's first
        let rest = &bytes[1..];
        if rest.windows(START.len()).any(|x| x == START) || rest.last() == Some(&START[0]) {
            self.lose_frames();
        }
        let next = self.send_frames(session, &last.frames, Some((index, &bytes)));
        self.last = Some(last);
        next
    }

    pub(super) fn send(&mut self, session: &mut ChannelSession<'_>, sent: Sent) -> Next {
        let next = self.send_frames(session, &sent.frames, None);
        self.last = Some(sent);
        next
    }

    /// Send `frames`, with the one at the index of `corrupt` replaced by its bytes, which the
    /// link layer drops
    fn send_frames(
        &mut self,
        session: &mut ChannelSession<'_>,
        frames: &[OutFrame],
        corrupt: Option<(usize, &[u8])>,
    ) -> Next {
        let mut input = Vec::new();
        let mut owed = Vec::new();
        let mut delivered = Vec::new();
        for (index, frame) in frames.iter().enumerate() {
            if let Some((_, bytes)) = corrupt.filter(|(x, _)| *x == index) {
                input.extend_from_slice(bytes);
                continue;
            }
            input.extend_from_slice(&frame.bytes);
            if self.whole_frames {
                self.links.read(frame, &mut owed);
            }
            if let Some(segment) = &frame.segment {
                let certain = self.reaches_transport(frame);
                self.assembly.segment(
                    frame.source,
                    frame.destination,
                    segment,
                    certain,
                    &mut delivered,
                );
            }
        }
        let mut deliveries = Vec::new();
        let mut exact = 0;
        for delivery in delivered {
            match delivery {
                // a fragment shorter than a request header is no request
                Delivered::Exact(_, fragment) if fragment.len() < REQUEST_HEADER_LENGTH => {}
                Delivered::Exact(head, fragment) => {
                    deliveries.push(Delivery::new(&head, Some(&fragment)));
                    exact += 1;
                }
                Delivered::Possible(head) => deliveries.push(Delivery::new(&head, None)),
                Delivered::Unknown => self.lose_frames(),
            }
        }
        for delivery in &deliveries {
            self.note_delivery(delivery);
        }
        if !self.whole_frames {
            self.lose_frames();
        }
        // a CONFIRM isn't a request: it can bring the next fragment of a response, or a READ
        // that waited for it
        let of = if deliveries.iter().any(|x| x.function != Some(CONFIRM)) {
            RunOf::Request
        } else {
            RunOf::Other
        };
        let owed = self.whole_frames.then_some(owed);
        let next = self.run(session, &input, of, owed);
        let known = deliveries
            .iter()
            .all(|x| x.function.is_some_and(|x| x != CONFIRM));
        if self.whole_frames && of == RunOf::Request && known {
            // the one request delivered for certain, if it's a valid request of a function the
            // outstation implements, with the next sequence
            let once = deliveries.first().filter(|x| {
                deliveries.len() == 1
                    && exact == 1
                    && x.control == Some(Control::request(self.seq))
                    && x.function.is_some_and(KnownFunction::is_known)
            });
            self.check_answers(&deliveries, once, &next);
        }
        next
    }

    /// Whether `frame` certainly reaches the transport layer: it's unconfirmed user data from
    /// an endpoint to an address an outstation of the channel accepts, read as a whole frame
    fn reaches_transport(&self, frame: &OutFrame) -> bool {
        let accepted = STATIONS.contains(&frame.destination)
            || frame.destination >= BROADCAST
            || (frame.destination == SELF_ADDRESS && self_station(&self.config).is_some());
        self.whole_frames
            && frame.control == MASTER_USER_DATA
            && frame.source < FIRST_RESERVED
            && accepted
    }

    /// The link layer may have read frames the harness doesn't know, so it can't tie what the
    /// channel does to what it sent until the session ends, and they may have been anything
    fn lose_frames(&mut self) {
        self.whole_frames = false;
        self.assembly.lost();
        self.links.lost();
        self.observer.may_have_broadcast(true);
        for station in 0..STATIONS.len() {
            self.observer.may_have_enabled(station);
        }
    }

    /// Note what a request that may be delivered may do to each outstation it may reach
    fn note_delivery(&mut self, delivery: &Delivery) {
        if delivery.destination >= BROADCAST {
            self.observer
                .may_have_broadcast(delivery.destination == BROADCAST_CONFIRM);
        }
        for (station, address) in STATIONS.into_iter().enumerate() {
            if delivery.destination != address && delivery.destination < SELF_ADDRESS {
                continue;
            }
            if delivery.function.is_none_or(|x| x == ENABLE_UNSOLICITED) {
                self.observer.may_have_enabled(station);
            }
            let confirms_last = delivery
                .control
                .is_none_or(|x| self.observer.confirms_last(station, x));
            let request = Incoming {
                function: delivery.function,
                seq: delivery.control.map(|x| x.seq),
                objects: delivery.objects.as_deref(),
                confirms_last,
            };
            self.requests.sent(station, &request, self.millis);
        }
    }

    /// ORACLE: solicited responses come only from the outstations a request that may have been
    /// delivered is addressed to, if they accept its master and its function is ever answered,
    /// so nothing answers a broadcast. They go to the request's master, and each is built now
    /// as the first fragment of a response, echoing the request's sequence, or is a response
    /// sent again, as a repeated READ gets the fragment that awaits a confirm. A valid request
    /// from the session's master to an outstation, `once`, is answered exactly once, unless it's
    /// a READ, which waits during an unsolicited confirm wait, or a SELECT, which is discarded if
    /// it repeats the selection's sequence with other contents
    fn check_answers(&self, deliveries: &[Delivery], once: Option<&Delivery>, next: &Next) {
        let answers = || self.observer.sent().iter().filter(|x| !x.control.uns);
        for sent in answers() {
            let answers_one = deliveries.iter().any(|delivery| {
                self.answers(delivery, sent.station)
                    && sent.destination == delivery.source
                    && (!sent.fresh
                        || (sent.control.fir
                            && delivery.control.is_none_or(|x| x.seq == sent.control.seq)))
            });
            assert!(
                answers_one,
                "outstation {} sent {sent:?}, which answers none of {deliveries:?}",
                STATIONS[sent.station]
            );
        }
        let Some(request) = once else {
            return;
        };
        let Some(station) = STATIONS.iter().position(|x| *x == request.destination) else {
            return;
        };
        let function = request.function.expect("a function");
        let answered_once = request.source == self.master_address()
            && !matches!(function, READ | SELECT)
            && !NO_RESPONSE.contains(&function)
            && matches!(next, Next::Op);
        if answered_once {
            let count = answers().filter(|x| x.station == station).count();
            assert_eq!(count, 1, "answers to a request of function {function}");
        }
    }

    /// Whether `station` may answer `delivery`
    fn answers(&self, delivery: &Delivery, station: usize) -> bool {
        let accepted = self.config.any_master || delivery.source == self.master_address();
        let addressed = delivery.destination == STATIONS[station]
            || (delivery.destination == SELF_ADDRESS
                && self_station(&self.config) == Some(station));
        let answered = delivery.function.is_none_or(|x| !NO_RESPONSE.contains(&x));
        accepted && addressed && answered
    }

    pub(super) fn send_confirm(
        &mut self,
        session: &mut ChannelSession<'_>,
        station: usize,
        control: Control,
    ) -> Next {
        let fragment = [control.to_byte(), CONFIRM];
        let master = self.master_address();
        let frames = self.segmenter.encode(&fragment, STATIONS[station], master);
        self.send_frames(session, &frames, None)
    }

    /// Update a point of a station's database
    fn update(
        &mut self,
        session: &mut ChannelSession<'_>,
        station: Station,
        index: u16,
        value: &Value,
    ) {
        let time = self.time();
        let flags = |x: u8| Flags::new(x);
        let station = station.index();
        let spacing = value.point_type().spacing(self.config.contiguous);
        let mut options = UpdateOptions::detect_event();
        let mut unsendable = false;
        let info = match value {
            Value::Binary { value, flags: x } => {
                let value = BinaryInput::new(*value, flags(*x), time);
                self.write_point(session, station, index, &value, options)
            }
            Value::DoubleBit { state, flags: x } => {
                let state = match state & 0x03 {
                    0 => DoubleBit::Intermediate,
                    1 => DoubleBit::DeterminedOff,
                    2 => DoubleBit::DeterminedOn,
                    _ => DoubleBit::Indeterminate,
                };
                let value = DoubleBitBinaryInput::new(state, flags(*x), time);
                self.write_point(session, station, index, &value, options)
            }
            Value::BinaryOutput { value, flags: x } => {
                let value = BinaryOutputStatus::new(*value, flags(*x), time);
                self.write_point(session, station, index, &value, options)
            }
            Value::Counter(value) => {
                let value = Counter::new(*value, Flags::ONLINE, time);
                self.write_point(session, station, index, &value, options)
            }
            Value::FrozenCounter(value) => {
                let value = FrozenCounter::new(*value, Flags::ONLINE, time);
                self.write_point(session, station, index, &value, options)
            }
            Value::Analog(value) => {
                let value = AnalogInput::new(*value, Flags::ONLINE, time);
                self.write_point(session, station, index, &value, options)
            }
            Value::AnalogOutput(value) => {
                let value = AnalogOutputStatus::new(*value, Flags::ONLINE, time);
                self.write_point(session, station, index, &value, options)
            }
            Value::OctetString(bytes) => {
                let bytes = &bytes[..bytes.len().min(usize::from(u8::MAX))];
                // a static value too large for an empty solicited fragment could never be read,
                // which is the application's to avoid, so it creates only the event, which the
                // outstation drops if no response it meets can carry it
                let fits = |buffer: usize| bytes.len() + ONE_VALUE_OVERHEAD <= buffer;
                if !fits(self.max_response[0]) {
                    options = UpdateOptions::new(false, EventMode::Detect);
                }
                // a response of either kind that meets the event drops it, if it can't carry it
                let smallest = if self.config.unsolicited {
                    self.max_response[0].min(self.max_response[1])
                } else {
                    self.max_response[0]
                };
                unsendable = !fits(smallest);
                let value = OctetString::new(bytes).expect("an octet string of 255 bytes at most");
                self.write_point(session, station, index, &value, options)
            }
        };
        let class = event_class(index, spacing);
        self.observer
            .record(station)
            .events
            .updated(info, class, unsendable);
    }

    /// Update the point at `index` of `station` with `options`
    fn write_point<T>(
        &mut self,
        session: &mut ChannelSession<'_>,
        station: usize,
        index: u16,
        value: &T,
        options: UpdateOptions,
    ) -> UpdateInfo
    where
        Database: Update<T>,
    {
        session
            .manage()
            .database(endpoint(STATIONS[station]))
            .expect("the outstation's database")
            .update(index, value, options)
    }

    /// Let `millis` pass, running the channel at each deadline it reports on the way, as a
    /// driver that sleeps until the deadline does
    fn advance(&mut self, session: &mut ChannelSession<'_>, millis: u64) -> Next {
        let end = self.millis + millis;
        while let Some(deadline) = self.deadline_by(end) {
            self.millis = deadline;
            if let next @ Next::Session(_) = self.run_idle(session, RunOf::Other) {
                return next;
            }
        }
        self.millis = end;
        self.run_idle(session, RunOf::Quiet)
    }

    /// Let `millis` pass at once, running the channel only at the end
    pub(super) fn jump(&mut self, session: &mut ChannelSession<'_>, millis: u64) -> Next {
        self.millis += millis;
        self.run_idle(session, RunOf::Other)
    }

    /// The deadline the channel reported, in milliseconds, if it's no later than `end`
    fn deadline_by(&self, end: u64) -> Option<u64> {
        self.deadline
            .map(|x| u64::try_from(x.to_elapsed().as_millis()).expect("milliseconds"))
            .filter(|x| *x <= end)
    }

    fn time(&self) -> Time {
        Time::synchronized(self.millis)
    }

    fn now(&self) -> Now {
        Now::new(self.monotonic(), None)
    }

    fn monotonic(&self) -> MonotonicTime {
        MonotonicTime::from_elapsed(Duration::from_millis(self.millis))
    }

    /// Run the channel with nothing to read
    pub(super) fn run_idle(&mut self, session: &mut ChannelSession<'_>, of: RunOf) -> Next {
        self.run(session, &[], of, Some(Vec::new()))
    }

    /// Poll the channel until it waits with nothing due, reading `input`, whole frames that call
    /// for the link replies `owed` if the harness knows them, as it asks for bytes, then check
    /// what the run did
    pub(super) fn run(
        &mut self,
        session: &mut ChannelSession<'_>,
        input: &[u8],
        of: RunOf,
        owed: Option<Vec<Owed>>,
    ) -> Next {
        self.observer.begin_run(owed);
        let next = self.poll_until_waiting(session, input, of);
        self.observer
            .check_replies(matches!(next, Next::Session(_)));
        if self.whole_frames {
            self.requests
                .check_run(&self.observer, self.millis, of == RunOf::Request);
        }
        self.requests.end_run();
        next
    }

    /// ORACLE: the channel waits within the poll budget; it closes only if malformed frames
    /// close the session; and polled before the deadline it reported, with nothing read and
    /// nothing updated, it sends nothing
    fn poll_until_waiting(
        &mut self,
        session: &mut ChannelSession<'_>,
        mut input: &[u8],
        of: RunOf,
    ) -> Next {
        let budget = POLLS_PER_INSTANT + input.len();
        for _ in 0..budget {
            let now = self.now();
            match session.poll(now) {
                Action::Transmit { tx, .. } => {
                    assert!(
                        of != RunOf::Quiet,
                        "sent at {} ms, before the deadline {:?}",
                        self.millis,
                        self.deadline
                    );
                    self.transmit(tx, now);
                }
                Action::Input { input, .. } => block_on(input.handle(now)),
                Action::Wait { read, deadline, .. } => {
                    if !input.is_empty() {
                        input = &input[read_from(read, input, self.config.read_chunk)..];
                    } else if deadline.is_none_or(|deadline| deadline > self.monotonic()) {
                        self.deadline = deadline;
                        return Next::Op;
                    }
                }
                Action::Close { fault, .. } => {
                    assert!(self.config.close_on_error, "the session closed: {fault:?}");
                    self.deadline = None;
                    return Next::Session(self.master);
                }
            }
        }
        panic!(
            "polled {budget} times at {} ms without waiting",
            self.millis
        );
    }

    /// Write the frames of the transmission `tx` begins
    fn transmit(&mut self, tx: Transmit<'_, Channel>, now: Now) {
        let master = self.master_address();
        let mut next = Some(tx);
        while let Some(tx) = next {
            self.observer.frame(tx.chunk().bytes(), master);
            next = tx.written(now);
        }
    }
}

/// Give `read` as much of `input`, which isn't empty, as it has space for, but no more than
/// `chunk` bytes unless it's 0. Returns how much
fn read_from(mut read: Read<'_, Channel>, input: &[u8], chunk: u8) -> usize {
    let space = read.space();
    let mut count = space.len().min(input.len());
    if chunk > 0 {
        count = count.min(usize::from(chunk));
    }
    assert!(count > 0, "no space to read into");
    space[..count].copy_from_slice(&input[..count]);
    read.received(count, PhysAddr::NONE);
    count
}

/// Run `future`, whose callbacks never wait, to completion
fn block_on<F: Future>(future: F) -> F::Output {
    let mut context = Context::from_waker(Waker::noop());
    match pin!(future).poll(&mut context) {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("a callback waited, which none of the application's does"),
    }
}
