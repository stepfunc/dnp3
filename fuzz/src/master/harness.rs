// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Runs a case: builds the master, applies the operations in sessions, and checks each run of
//! the master and each session's end

use std::cell::RefCell;
use std::rc::Rc;
use std::slice;
use std::time::Duration;

use dnp3_core::app::{BufferSize, Timestamp};
use dnp3_core::decode::{AppDecodeLevel, DecodeLevel, LinkDecodeLevel, TransportDecodeLevel};
use dnp3_core::driver::{Action, EndReason, MonotonicTime, Now, PhysAddr, Transmit};
use dnp3_core::link::LinkErrorMode;
use dnp3_core::master::{Management, Master, MasterConfig, MasterSetup, PollId, Session};

use super::answer::{answer, Request};
use super::app::{FuzzApp, Sinks};
use super::case::{
    Body, Case, LinkControl, LogCase, Manage, MasterCase, Op, Part, Reason, Respond, Source, To,
    Unsolicited, MASTER, SOURCES, STATIONS, UNKNOWN,
};
use super::ledger::{Block, Fragment, Header};
use super::log;
use super::objects::encode;
use super::record::Record;
use super::requests::{association, endpoint, poll, submit};
use crate::wire::{
    block_on, could_begin_frame, encode_frame, read_from, Control, Frame, ACK, CONFIRMED_USER_DATA,
    FCB, FCV, LINK_STATUS, MAX_SEGMENT_DATA, NACK, NOT_SUPPORTED, PRM, REQUEST_LINK_STATUS,
    RESET_LINK_STATES, RESPONSE, TEST_LINK_STATES, UNSOLICITED_RESPONSE,
};

type FuzzMaster = Master<FuzzApp, Sinks>;
type FuzzSession<'a> = Session<'a, FuzzApp, Sinks>;

/// How often the master may be polled at one instant without reading, besides a few times for
/// each frame it reads and each request and poll it may have to fail, before it counts as never
/// waiting
const POLLS_PER_INSTANT: usize = 64;
/// The polls a frame the master reads may cost besides reading it: a link reply, handling the
/// fragment it completes, and a confirm
const POLLS_PER_FRAME: usize = 4;
/// The fewest bytes a frame takes: a header and its CRC
const MIN_FRAME: usize = 10;

/// The largest fragment the harness sends: more than the largest receive buffer it configures,
/// so the master discards a longer one before any handler is told of it
const MAX_FRAGMENT: usize = 4200;

/// Run `case` and check every oracle
pub fn run(case: &Case) {
    let record = Rc::new(RefCell::new(Record::new(&case.master)));
    let mut harness = Harness::new(case.master, &record);
    let mut master = harness.master(case);
    let mut ops = case.ops.iter();
    loop {
        let mut session = master.begin_session(None);
        let end = harness.run_session(&mut session, &mut ops);
        harness.abandon_partial();
        match end.reason {
            Some(reason) => drop(session.end(reason)),
            None => drop(session),
        }
        record.borrow().check_session_end();
        let Some(gap) = end.gap else {
            return;
        };
        // what follows the end of a session happens before the next begins
        while let Some(Op::Manage(op)) = ops.as_slice().first() {
            ops.next();
            harness.manage(master.manage(), op);
        }
        harness.millis += gap;
    }
}

/// The state of a case's run that outlives its sessions
struct Harness {
    config: MasterCase,
    record: Rc<RefCell<Record>>,
    /// the monotonic time, in milliseconds
    millis: u64,
    /// the wall time at monotonic time 0, if there is one
    wall: Option<u32>,
    /// the deadline the master reported when it last waited
    deadline: Option<MonotonicTime>,
    /// the most bytes, less 1, the master reads at once, if limited
    read_size: Option<u8>,
    /// the polls once it has read its input, or less 1 if it has none, after which the next run
    /// stops, if it's interrupted
    interrupt: Option<u8>,
    /// the frames the next run writes before it drops the token of one, if it stops one
    stop: Option<u8>,
    /// the bytes of the frame whose token the last run dropped, until they're written or the
    /// transmission is abandoned
    dropped: Option<Vec<u8>>,
    /// whether the last run stopped before the master waited
    partial: bool,
    polls: Vec<PollId>,
}

/// How a session ends
struct End {
    /// why, or `None` if it's dropped without being ended
    reason: Option<EndReason>,
    /// the milliseconds before the next session, if there is one
    gap: Option<u64>,
}

/// What comes after an operation
enum Next {
    Op,
    End(End),
}

/// What a run of the master is for
#[derive(Copy, Clone, PartialEq, Eq)]
enum RunOf {
    /// anything that may make the master send
    Other,
    /// time passing short of the deadline the master reported, which may bring nothing
    Quiet,
}

impl Harness {
    fn new(config: MasterCase, record: &Rc<RefCell<Record>>) -> Self {
        Self {
            config,
            record: Rc::clone(record),
            millis: 0,
            wall: config.wall,
            deadline: None,
            read_size: None,
            interrupt: None,
            stop: None,
            dropped: None,
            partial: false,
            polls: Vec::new(),
        }
    }

    /// The master `case` configures, with its first associations and their polls
    fn master(&mut self, case: &Case) -> FuzzMaster {
        let config = MasterConfig::new(endpoint(MASTER))
            .tx_buffer_size(self.config.tx_buffer())
            .rx_buffer_size(BufferSize::saturating(self.config.rx_buffer()))
            .parse_zero_length_strings(self.config.zero_length_strings);
        let mut setup = MasterSetup::new();
        let now = self.monotonic();
        for (station, assoc) in case.associations.iter().enumerate() {
            let Some(assoc) = assoc else {
                continue;
            };
            let app = FuzzApp::new(station, &self.record);
            let mut added = setup
                .add_association(
                    endpoint(STATIONS[station]),
                    PhysAddr::NONE,
                    association(assoc),
                    app,
                    now,
                )
                .expect("a new association");
            for case in &assoc.polls {
                let (read, period) = poll(case);
                self.polls.push(added.add_poll(read, period, now));
            }
            self.record.borrow_mut().added(station);
        }
        let mode = if self.config.close_on_error {
            LinkErrorMode::Close
        } else {
            LinkErrorMode::Discard
        };
        let mut master = Master::stream(&config, setup, mode);
        log::enable(self.config.log.is_some());
        if let Some(levels) = self.config.log {
            master.manage().set_decode_level(decode_level(levels));
        }
        master
    }

    /// Apply operations to a session until one ends it, or none are left
    fn run_session(&mut self, session: &mut FuzzSession<'_>, ops: &mut slice::Iter<'_, Op>) -> End {
        {
            let mut record = self.record.borrow_mut();
            record.observer.begin_session();
            record.ledger.begin_session();
        }
        self.deadline = None;
        self.partial = false;
        if let Next::End(end) = self.run(session, &[], RunOf::Other) {
            return end;
        }
        for op in ops.by_ref() {
            if let Next::End(end) = self.apply(session, op) {
                return end;
            }
        }
        End {
            reason: Some(EndReason::Shutdown),
            gap: None,
        }
    }

    /// The session ends: a transmission whose token the last run dropped, or that it stopped
    /// between two frames of, is abandoned
    fn abandon_partial(&mut self) {
        let observer = &mut self.record.borrow_mut().observer;
        match self.dropped.take() {
            Some(bytes) => observer.abandoned(&bytes),
            None => observer.abandoned_open(None),
        }
    }

    fn apply(&mut self, session: &mut FuzzSession<'_>, op: &Op) -> Next {
        match op {
            Op::Respond(respond) => {
                let bytes = self.respond(respond);
                self.run(session, &bytes, RunOf::Other)
            }
            Op::Unsolicited(unsolicited) => {
                let bytes = self.unsolicited(unsolicited);
                self.run(session, &bytes, RunOf::Other)
            }
            Op::User { to, request } => {
                let (station, address) = match to {
                    To::Station(station) => (station.index(), STATIONS[station.index()]),
                    To::Unknown => (3, UNKNOWN),
                };
                submit(session, station, endpoint(address), request, &self.record);
                self.run(session, &[], RunOf::Other)
            }
            Op::Advance { seconds, millis } => {
                let millis = u64::from(*seconds) * 1000 + u64::from(*millis);
                self.advance(session, millis)
            }
            Op::LinkFrame { from, control } => {
                let station = self.source(*from);
                let control = link_control(*control);
                self.record
                    .borrow_mut()
                    .observer
                    .sent_link_frame(control, SOURCES[station]);
                let mut bytes = Vec::new();
                encode_frame(control, MASTER, SOURCES[station], &[], &mut bytes);
                self.run(session, &bytes, RunOf::Other)
            }
            Op::Corrupt { respond, at, xor } => {
                let mut bytes = self.respond(respond);
                let at = usize::from(*at) % bytes.len();
                bytes[at] ^= (*xor).max(1);
                self.foreign_bytes();
                self.record.borrow_mut().observer.garbage = true;
                self.run(session, &bytes, RunOf::Other)
            }
            Op::Bytes(bytes) => {
                if could_begin_frame(bytes) {
                    self.foreign_bytes();
                }
                self.record.borrow_mut().observer.garbage |= !bytes.is_empty();
                self.run(session, bytes, RunOf::Other)
            }
            Op::ReadSize(size) => {
                self.read_size = *size;
                Next::Op
            }
            Op::Wall(wall) => {
                self.wall = *wall;
                Next::Op
            }
            Op::Interrupt(polls) => {
                self.interrupt = Some(*polls);
                Next::Op
            }
            Op::Stop(frames) => {
                self.stop = Some(*frames);
                Next::Op
            }
            Op::Manage(op) => {
                self.manage(session.manage(), op);
                self.run(session, &[], RunOf::Other)
            }
            Op::EndSession { reason, gap } => Next::End(End {
                reason: match reason {
                    Reason::Disconnected => Some(EndReason::Disconnected),
                    Reason::Disabled => Some(EndReason::Disabled),
                    Reason::Shutdown => Some(EndReason::Shutdown),
                    Reason::Dropped => None,
                },
                gap: Some(u64::from(*gap)),
            }),
        }
    }

    /// Change the associations and polls, during a session or between two
    fn manage(&mut self, mut manage: Management<'_, FuzzApp, Sinks>, op: &Manage) {
        let now = self.monotonic();
        match op {
            Manage::AddAssociation { station, config } => {
                let station = station.index();
                let app = FuzzApp::new(station, &self.record);
                let address = endpoint(STATIONS[station]);
                if let Ok(mut added) =
                    manage.add_association(address, PhysAddr::NONE, association(config), app, now)
                {
                    for case in &config.polls {
                        let (read, period) = poll(case);
                        self.polls.push(added.add_poll(read, period, now));
                    }
                    self.record.borrow_mut().added(station);
                }
            }
            Manage::RemoveAssociation(station) => {
                let station = station.index();
                let removed = manage.remove_association(endpoint(STATIONS[station]));
                if removed.is_some() {
                    drop(removed);
                    let mut record = self.record.borrow_mut();
                    // a transmission to the association goes with it
                    let to_it = |bytes: &Vec<u8>| {
                        let frame = Frame::from_core(bytes, true);
                        frame.is_primary() && frame.destination == STATIONS[station]
                    };
                    match self.dropped.take_if(|x| to_it(x)) {
                        Some(bytes) => record.observer.abandoned(&bytes),
                        None => record.observer.abandoned_open(Some(STATIONS[station])),
                    }
                    record.removed(station);
                }
            }
            Manage::AddPoll {
                station,
                poll: case,
            } => {
                let (read, period) = poll(case);
                let address = endpoint(STATIONS[station.index()]);
                if let Ok(id) = manage.add_poll(address, read, period, now) {
                    self.polls.push(id);
                }
            }
            Manage::DemandPoll(back) => {
                if let Some(id) = self.poll_id(*back) {
                    let _ = manage.demand_poll(id);
                }
            }
            Manage::RemovePoll(back) => {
                if let Some(id) = self.poll_id(*back) {
                    let _ = manage.remove_poll(id);
                }
            }
        }
    }

    /// The poll added `back` polls before the last, modulo the polls added
    fn poll_id(&self, back: u8) -> Option<PollId> {
        let count = self.polls.len();
        let back = usize::from(back).checked_rem(count)?;
        Some(self.polls[count - 1 - back])
    }

    /// Bytes the harness didn't build as whole frames reach the master: they may hold frames, or
    /// parts of frames, of any outstation
    fn foreign_bytes(&mut self) {
        self.record.borrow_mut().observer.whole_frames = false;
    }

    /// The index in [`SOURCES`] of the outstation `source` names
    fn source(&self, source: Source) -> usize {
        match source {
            Source::Requested => self.record.borrow().observer.last_requested,
            Source::Station(station) => station.index(),
            Source::Unknown => 3,
        }
    }

    /// The frames of the solicited response `respond`
    fn respond(&mut self, respond: &Respond) -> Vec<u8> {
        let station = self.source(respond.from);
        let mut record = self.record.borrow_mut();
        record.abort = respond.abort;
        let state = &record.observer.stations[station];
        let request = state.last_request.clone().unwrap_or(Request {
            seq: 0,
            function: 1,
            objects: Vec::new(),
        });
        let (fir, fin) = match respond.part {
            Part::Only => (true, true),
            Part::First => (true, false),
            Part::Middle => (false, false),
            Part::Last => (false, true),
        };
        let expected = if fir {
            request.seq
        } else {
            record.observer.next_response_seq(station)
        };
        let (function, uns) = respond.function.unwrap_or((RESPONSE, false));
        let control = Control {
            fir,
            fin,
            con: respond.con,
            uns,
            seq: expected.wrapping_add(respond.seq.unwrap_or(0)) & 0x0F,
        };
        let mut fragment = header_bytes(control, function, respond.iin);
        let mut values = Fragment::default();
        let block = match &respond.body {
            Body::Answer(x) => answer(&request, x, &mut fragment, &mut values),
            Body::Objects(objects) => {
                for object in objects {
                    encode(object, &mut fragment, &mut values);
                }
                None
            }
        };
        let destination = respond.destination.unwrap_or(MASTER);
        send(&mut record, station, fragment, values, block, destination)
    }

    /// The frames of the unsolicited response `unsolicited`
    fn unsolicited(&mut self, unsolicited: &Unsolicited) -> Vec<u8> {
        let station = self.source(unsolicited.from);
        let mut record = self.record.borrow_mut();
        record.abort = unsolicited.abort;
        let last = record.observer.unsolicited_seq(station);
        let seq = match (last, unsolicited.repeat) {
            (Some(last), true) => last,
            (Some(last), false) => last.wrapping_add(1),
            (None, _) => 0,
        };
        let (fir, fin, uns, function) =
            unsolicited
                .fuzzed
                .unwrap_or((true, true, true, UNSOLICITED_RESPONSE));
        let control = Control {
            fir,
            fin,
            con: !unsolicited.no_confirm,
            uns,
            seq: seq.wrapping_add(unsolicited.seq_offset.unwrap_or(0)) & 0x0F,
        };
        let mut fragment = header_bytes(control, function, unsolicited.iin);
        let mut values = Fragment::default();
        for object in &unsolicited.objects {
            encode(object, &mut fragment, &mut values);
        }
        send(&mut record, station, fragment, values, None, MASTER)
    }

    /// Let `millis` pass, running the master at each deadline it reports on the way, as a
    /// driver that sleeps until the deadline does
    fn advance(&mut self, session: &mut FuzzSession<'_>, millis: u64) -> Next {
        let end = self.millis + millis;
        while let Some(deadline) = self.deadline_by(end) {
            self.millis = self.millis.max(deadline);
            if let next @ Next::End(_) = self.run(session, &[], RunOf::Other) {
                return next;
            }
        }
        self.millis = end;
        self.run(session, &[], RunOf::Quiet)
    }

    /// The deadline the master reported, in milliseconds, if it's no later than `end`
    fn deadline_by(&self, end: u64) -> Option<u64> {
        self.deadline
            .map(|x| u64::try_from(x.to_elapsed().as_millis()).expect("milliseconds"))
            .filter(|x| *x <= end)
    }

    fn now(&self) -> Now {
        let wall = self
            .wall
            .map(|wall| Timestamp::new(u64::from(wall) + self.millis));
        Now::new(self.monotonic(), wall)
    }

    fn monotonic(&self) -> MonotonicTime {
        MonotonicTime::from_elapsed(Duration::from_millis(self.millis))
    }

    /// Poll the master until it waits with nothing due, reading `input` as it asks for bytes,
    /// then check what the run did
    fn run(&mut self, session: &mut FuzzSession<'_>, input: &[u8], of: RunOf) -> Next {
        self.partial = false;
        let next = self.poll_until_waiting(session, input, of);
        if !self.partial {
            let mut record = self.record.borrow_mut();
            let checked = matches!(next, Next::Op) && record.observer.whole_frames;
            record.end_run(checked);
        }
        next
    }

    /// ORACLE: the master waits within the poll budget; it closes only if malformed frames close
    /// the session, and only in a session that read bytes the harness didn't build as frames;
    /// and polled before the deadline it reported, with nothing read, it sends nothing
    fn poll_until_waiting(
        &mut self,
        session: &mut FuzzSession<'_>,
        mut input: &[u8],
        of: RunOf,
    ) -> Next {
        let pending = self.record.borrow().requests.pending();
        // a request costs a poll for each of its frames, and a few for what it starts
        let per_request = 4 + self.config.tx_buffer().value().div_ceil(MAX_SEGMENT_DATA);
        let budget = POLLS_PER_INSTANT
            + POLLS_PER_FRAME * (input.len() / MIN_FRAME + 1)
            + per_request * (pending + self.polls.len());
        // a run with input may stop right after its last read; a run of no polls is no run
        let interrupt = self
            .interrupt
            .take()
            .map(|x| usize::from(x) + usize::from(input.is_empty()));
        let mut stop = self.stop.take();
        // the polls once the input is read, and those that read nothing
        let (mut after_input, mut counted) = (0, 0);
        loop {
            if input.is_empty() {
                if Some(after_input) == interrupt {
                    return self.stopped();
                }
                after_input += 1;
            }
            assert!(
                counted < budget,
                "polled {budget} times at {} ms without waiting",
                self.millis
            );
            let now = self.now();
            match session.poll(now) {
                Action::Transmit { tx, .. } => {
                    counted += 1;
                    assert!(
                        of != RunOf::Quiet,
                        "sent at {} ms, before the deadline {:?}",
                        self.millis,
                        self.deadline
                    );
                    let mut writing = None;
                    let stop = if input.is_empty() {
                        &mut stop
                    } else {
                        &mut writing
                    };
                    if self.transmit(tx, now, stop) {
                        return self.stopped();
                    }
                }
                Action::Input { input, .. } => {
                    counted += 1;
                    block_on(input.handle(now));
                }
                Action::Wait { read, deadline, .. } => {
                    if !input.is_empty() {
                        let limit = self.read_size.map_or(usize::MAX, |x| usize::from(x) + 1);
                        input = &input[read_from(read, input, limit)..];
                        if input.is_empty() {
                            self.record.borrow_mut().observer.read_all();
                        }
                    } else if deadline.is_none_or(|deadline| deadline > self.monotonic()) {
                        self.deadline = deadline;
                        return Next::Op;
                    } else {
                        counted += 1;
                    }
                }
                Action::Close { fault, .. } => {
                    assert!(self.config.close_on_error, "the session closed: {fault:?}");
                    assert!(
                        self.record.borrow().observer.garbage,
                        "the session closed without reading bytes that aren't frames: {fault:?}"
                    );
                    return Next::End(End {
                        reason: Some(EndReason::Link(fault)),
                        gap: Some(0),
                    });
                }
            }
        }
    }

    /// The run stopped before the master waited: it may have work due now
    fn stopped(&mut self) -> Next {
        self.partial = true;
        self.deadline = Some(self.monotonic());
        Next::Op
    }

    /// Check the frame `tx` offers as it's written, unless `stop` says how many frames to write
    /// before dropping the token of the next. Returns whether it dropped this one.
    /// ORACLE: the token of a frame dropped offers the same frame again
    fn transmit(&mut self, tx: Transmit<'_, FuzzMaster>, now: Now, stop: &mut Option<u8>) -> bool {
        let bytes = tx.chunk().bytes();
        if let Some(dropped) = self.dropped.take() {
            assert_eq!(
                dropped, bytes,
                "the frame whose token was dropped isn't offered again"
            );
        }
        if *stop == Some(0) {
            self.dropped = Some(bytes.to_vec());
            return true;
        }
        *stop = stop.map(|x| x - 1);
        let reading = self.record.borrow().reading();
        self.record.borrow_mut().observer.frame(bytes, reading);
        tx.written(now);
        false
    }
}

fn header_bytes(control: Control, function: u8, iin: Option<(u8, u8)>) -> Vec<u8> {
    let (iin1, iin2) = iin.unwrap_or((0, 0));
    vec![control.to_byte(), function, iin1, iin2]
}

/// Record the response `fragment` that `station` sends to `destination`, with `values` and
/// the file block `block`, and return its frames
fn send(
    record: &mut Record,
    station: usize,
    mut fragment: Vec<u8>,
    values: Fragment,
    block: Option<Block>,
    destination: u16,
) -> Vec<u8> {
    fragment.truncate(MAX_FRAGMENT);
    let function = fragment[1];
    if destination == MASTER {
        let control = Control::from_byte(fragment[0]);
        record.observer.sent_response(station, function, control);
        // the master discards a fragment longer than its receive buffer
        let fits = fragment.len() <= record.observer.max_response;
        if fits && matches!(function, RESPONSE | UNSOLICITED_RESPONSE) {
            let header = Header {
                control: fragment[0],
                function,
                iin: (fragment[2], fragment[3]),
            };
            record
                .ledger
                .fragment(station, header, &fragment, values, block);
        }
    }
    record.observer.stations[station]
        .segmenter
        .encode(&fragment, destination, SOURCES[station])
        .into_iter()
        .flat_map(|x| x.bytes)
        .collect()
}

fn decode_level(case: LogCase) -> DecodeLevel {
    let application = [
        AppDecodeLevel::Nothing,
        AppDecodeLevel::Header,
        AppDecodeLevel::ObjectHeaders,
        AppDecodeLevel::ObjectValues,
    ];
    let transport = [
        TransportDecodeLevel::Nothing,
        TransportDecodeLevel::Header,
        TransportDecodeLevel::Payload,
    ];
    let link = [
        LinkDecodeLevel::Nothing,
        LinkDecodeLevel::Header,
        LinkDecodeLevel::Payload,
    ];
    DecodeLevel {
        application: application[usize::from(case.application) % application.len()],
        transport: transport[usize::from(case.transport) % transport.len()],
        link: link[usize::from(case.link) % link.len()],
    }
}

fn link_control(control: LinkControl) -> u8 {
    let fcb = |set: bool| if set { FCB } else { 0 };
    match control {
        LinkControl::LinkStatus => LINK_STATUS,
        LinkControl::RequestLinkStatus => PRM | REQUEST_LINK_STATUS,
        LinkControl::Ack => ACK,
        LinkControl::Nack => NACK,
        LinkControl::NotSupported => NOT_SUPPORTED,
        LinkControl::ResetLinkStates => PRM | RESET_LINK_STATES,
        LinkControl::TestLinkStates { fcb: set } => PRM | FCV | fcb(set) | TEST_LINK_STATES,
        LinkControl::ConfirmedUserData { fcb: set } => PRM | FCV | fcb(set) | CONFIRMED_USER_DATA,
        LinkControl::Other(control) => control,
    }
}
