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

use dnp3_core::app::measurement::{AnalogInput, BinaryInput, Counter, Flags, Time};
use dnp3_core::driver::{Action, MonotonicTime, Now, PhysAddr, Read, Transmit};
use dnp3_core::outstation::database::{Database, Update, UpdateOptions};

use super::app::Record;
use super::case::{
    Case, ChannelCase, Header, Op, Request, Station, BROADCAST, MASTER, OTHER_MASTER, SELF_ADDRESS,
    STATIONS,
};
use super::channel::{
    channel, endpoint, event_class, response_buffer, Channel, ChannelSession, ANALOG_SPACING,
    BINARY_SPACING, COUNTER_SPACING,
};
use super::observer::Observer;
use super::requests::Requests;
use crate::wire::{
    could_begin_frame, encode_frame, Control, Segmenter, CONFIRM, ENABLE_UNSOLICITED, NO_RESPONSE,
    READ, SELECT,
};

/// How often the channel may be polled at one instant, besides once for each byte it reads,
/// before it counts as never waiting
const POLLS_PER_INSTANT: usize = 64;

/// The largest fragment the harness sends: the default receive buffer of a channel
const MAX_REQUEST: usize = 2048;

/// The broadcast address whose requests ask for a confirm of the response that reports them
const BROADCAST_CONFIRM: u16 = 0xFFFE;

/// Run `case` and check every oracle
pub fn run(case: &Case) {
    let records = [Rc::default(), Rc::default()];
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
    last_request: Option<SentRequest>,
    observer: Observer,
    /// what each outstation was sent in the session
    requests: Requests,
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

/// A request the harness sent
pub(super) struct SentRequest {
    /// its frames
    bytes: Vec<u8>,
    control: Control,
    function: u8,
    /// its object headers
    objects: Vec<u8>,
    source: u16,
    destination: u16,
    /// whether it's a valid request with the next sequence, rather than one with fuzzed fields
    well_formed: bool,
}

/// What a run of the channel is for, which decides what it may do
#[derive(Copy, Clone, PartialEq, Eq)]
pub(super) enum RunOf {
    /// a request, whose answers [`Harness::check_answers`] checks
    Request,
    /// anything else: bytes, a confirm, an update, a deadline reached
    Other,
    /// time passing short of the deadline the channel reported, which may bring nothing
    Quiet,
}

impl Harness {
    fn new(case: &Case, records: [Rc<RefCell<Record>>; 2]) -> Self {
        let config = case.channel;
        Self {
            config,
            millis: 0,
            deadline: None,
            segmenter: Segmenter::default(),
            seq: 0,
            last_request: None,
            observer: Observer::new(
                records,
                response_buffer(&config).value(),
                case.application.iin,
                !case.application.assign_class,
            ),
            requests: Requests::default(),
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
        if let next @ Next::Session(_) = self.run(session, &[], RunOf::Other) {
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
                let request = self.fuzzed_request(request);
                self.send_request(session, request)
            }
            Op::Known {
                to,
                function,
                headers,
            } => {
                let request = self.next_request(function.code(), headers, to.address());
                self.send_request(session, request)
            }
            Op::Repeat => match self.last_request.take() {
                Some(request) => self.send_request(session, request),
                None => Next::Op,
            },
            Op::Again { function } => match self.last_request.take() {
                Some(last) => {
                    let headers = [Header::Raw(last.objects)];
                    let request = self.next_request(function.code(), &headers, last.destination);
                    self.send_request(session, request)
                }
                None => Next::Op,
            },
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
                    self.whole_frames = false;
                    self.observer.may_have_broadcast(true);
                    for station in 0..STATIONS.len() {
                        self.observer.may_have_enabled(station);
                    }
                }
                self.run(session, bytes, RunOf::Other)
            }
            Op::LinkHeader {
                control,
                destination,
                source,
            } => {
                let mut bytes = Vec::new();
                encode_frame(*control, *destination, *source, &[], &mut bytes);
                self.run(session, &bytes, RunOf::Other)
            }
            Op::Advance { seconds, millis } => {
                let millis = u64::from(*seconds) * 1000 + u64::from(*millis);
                self.advance(session, millis)
            }
            Op::Binary {
                station,
                index,
                value,
                flags,
            } => {
                let value = BinaryInput::new(*value, Flags::new(*flags), self.time());
                self.update(session, *station, *index, BINARY_SPACING, &value)
            }
            Op::Analog {
                station,
                index,
                value,
            } => {
                let value = AnalogInput::new(*value, Flags::ONLINE, self.time());
                self.update(session, *station, *index, ANALOG_SPACING, &value)
            }
            Op::Counter {
                station,
                index,
                value,
            } => {
                let value = Counter::new(*value, Flags::ONLINE, self.time());
                self.update(session, *station, *index, COUNTER_SPACING, &value)
            }
            Op::NewSession { other_master } => Next::Session(other_master.then_some(OTHER_MASTER)),
        }
    }

    fn fuzzed_request(&mut self, request: &Request) -> SentRequest {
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
        let mut sent = self.request(
            control,
            request.function,
            &request.headers,
            source,
            request.to.address(),
        );
        sent.well_formed = false;
        sent
    }

    /// A request from the session's master to `destination` with the next sequence
    pub(super) fn next_request(
        &mut self,
        function: u8,
        headers: &[Header],
        destination: u16,
    ) -> SentRequest {
        self.seq = self.seq.wrapping_add(1);
        let control = Control::request(self.seq);
        let source = self.master_address();
        self.request(control, function, headers, source, destination)
    }

    /// The frames of a request with `headers`
    fn request(
        &mut self,
        control: Control,
        function: u8,
        headers: &[Header],
        source: u16,
        destination: u16,
    ) -> SentRequest {
        let mut fragment = vec![control.to_byte(), function];
        for header in headers {
            header.encode(&mut fragment);
        }
        fragment.truncate(MAX_REQUEST);
        let mut bytes = Vec::new();
        self.segmenter
            .encode(&fragment, destination, source, &mut bytes);
        SentRequest {
            bytes,
            control,
            function,
            objects: fragment.split_off(2),
            source,
            destination,
            well_formed: true,
        }
    }

    pub(super) fn send_request(
        &mut self,
        session: &mut ChannelSession<'_>,
        request: SentRequest,
    ) -> Next {
        self.note_request(&request);
        // a CONFIRM isn't a request: it can bring the next fragment of a response, or a READ
        // that waited for it
        let of = if request.function == CONFIRM {
            RunOf::Other
        } else {
            RunOf::Request
        };
        let next = self.run(session, &request.bytes, of);
        if self.whole_frames && of == RunOf::Request {
            self.check_answers(&request, &next);
        }
        self.last_request = Some(request);
        next
    }

    /// Note what `request` may do to each outstation it may reach
    fn note_request(&mut self, request: &SentRequest) {
        if request.destination >= BROADCAST {
            self.observer
                .may_have_broadcast(request.destination == BROADCAST_CONFIRM);
        }
        for (station, address) in STATIONS.into_iter().enumerate() {
            if request.destination != address && request.destination < SELF_ADDRESS {
                continue;
            }
            if request.function == ENABLE_UNSOLICITED {
                self.observer.may_have_enabled(station);
            }
            let confirms_last = self.observer.confirms_last(station, request.control);
            self.requests.sent(
                station,
                request.function,
                request.control.seq,
                self.millis,
                confirms_last,
            );
        }
    }

    /// ORACLE: solicited responses come only from the outstations a request is addressed to,
    /// if they accept its master and its function is ever answered, so nothing answers a
    /// broadcast. They go to the request's master, and each is built now as the first fragment
    /// of a response, echoing the request's sequence, or is a response sent again, as a
    /// repeated READ gets the fragment that awaits a confirm. A valid request from the
    /// session's master to an outstation is answered exactly once, unless it's a READ, which
    /// waits during an unsolicited confirm wait, or a SELECT, which is discarded if it repeats
    /// the selection's sequence with other contents
    fn check_answers(&self, request: &SentRequest, next: &Next) {
        let answers = || self.observer.sent().iter().filter(|x| !x.control.uns);
        for sent in answers() {
            assert!(
                self.answers(request, sent.station),
                "outstation {} answered a request of function {} from {} to {:#06X}",
                STATIONS[sent.station],
                request.function,
                request.source,
                request.destination
            );
            assert_eq!(
                sent.destination, request.source,
                "a response to another master"
            );
            if sent.fresh {
                assert!(sent.control.fir, "a response to a request without FIR");
                assert_eq!(
                    sent.control.seq, request.control.seq,
                    "a response with another sequence"
                );
            }
        }
        let Some(station) = STATIONS.iter().position(|x| *x == request.destination) else {
            return;
        };
        let answered_once = request.well_formed
            && request.source == self.master_address()
            && !matches!(request.function, READ | SELECT)
            && !NO_RESPONSE.contains(&request.function)
            && matches!(next, Next::Op);
        if answered_once {
            let count = answers().filter(|x| x.station == station).count();
            assert_eq!(
                count, 1,
                "answers to a request of function {}",
                request.function
            );
        }
    }

    /// Whether `station` may answer `request`
    fn answers(&self, request: &SentRequest, station: usize) -> bool {
        let accepted = self.config.any_master || request.source == self.master_address();
        let addressed = request.destination == STATIONS[station]
            || (request.destination == SELF_ADDRESS && self.config.self_address);
        accepted && addressed && !NO_RESPONSE.contains(&request.function)
    }

    pub(super) fn send_confirm(
        &mut self,
        session: &mut ChannelSession<'_>,
        station: usize,
        control: Control,
    ) -> Next {
        let mut bytes = Vec::new();
        let fragment = [control.to_byte(), CONFIRM];
        let master = self.master_address();
        self.segmenter
            .encode(&fragment, STATIONS[station], master, &mut bytes);
        let confirms_last = self.observer.confirms_last(station, control);
        self.requests
            .sent(station, CONFIRM, control.seq, self.millis, confirms_last);
        self.run(session, &bytes, RunOf::Other)
    }

    /// Update the point at `index` of a type whose indices are `spacing` apart
    fn update<T>(
        &mut self,
        session: &mut ChannelSession<'_>,
        station: Station,
        index: u8,
        spacing: u16,
        value: &T,
    ) -> Next
    where
        Database: Update<T>,
    {
        let station = station.index();
        let index = u16::from(index);
        let info = session
            .manage()
            .database(endpoint(STATIONS[station]))
            .expect("the outstation's database")
            .update(index, value, UpdateOptions::detect_event());
        let class = event_class(index, spacing);
        self.observer.record(station).events.updated(info, class);
        self.run(session, &[], RunOf::Other)
    }

    /// Let `millis` pass, running the channel at each deadline it reports on the way, as a
    /// driver that sleeps until the deadline does
    fn advance(&mut self, session: &mut ChannelSession<'_>, millis: u64) -> Next {
        let end = self.millis + millis;
        while let Some(deadline) = self.deadline_by(end) {
            self.millis = deadline;
            if let next @ Next::Session(_) = self.run(session, &[], RunOf::Other) {
                return next;
            }
        }
        self.millis = end;
        self.run(session, &[], RunOf::Quiet)
    }

    /// Let `millis` pass at once, running the channel only at the end
    pub(super) fn jump(&mut self, session: &mut ChannelSession<'_>, millis: u64) -> Next {
        self.millis += millis;
        self.run(session, &[], RunOf::Other)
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

    /// Poll the channel until it waits with nothing due, reading `input` as it asks for bytes,
    /// then check what the run did
    pub(super) fn run(
        &mut self,
        session: &mut ChannelSession<'_>,
        input: &[u8],
        of: RunOf,
    ) -> Next {
        self.observer.begin_run();
        let next = self.poll_until_waiting(session, input, of);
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
                        input = &input[read_from(read, input)..];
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

/// Give `read` as much of `input`, which isn't empty, as it has space for. Returns how much
fn read_from(mut read: Read<'_, Channel>, input: &[u8]) -> usize {
    let space = read.space();
    let count = space.len().min(input.len());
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
