// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! What the outstations send, checked frame by frame and response by response

use std::cell::{RefCell, RefMut};
use std::rc::Rc;

use super::app::Record;
use super::assembly::Delivery;
use super::case::{KnownFunction, STATIONS};
use super::links::Owed;
use crate::wire::{
    iin1, iin2, iin_objects, reads_only_events, reads_only_iin, walk_events, Control, Frame, Iin,
    IinRead, Reassembly, Response, CONFIRM, NO_RESPONSE, READ, RESPONSE_HEADER_LENGTH,
};

/// The IIN1 bit of each class of events
const CLASS_BITS: [(u8, u8); 3] = [
    (1, iin1::CLASS_1_EVENTS),
    (2, iin1::CLASS_2_EVENTS),
    (3, iin1::CLASS_3_EVENTS),
];

/// Checks what the channel sends, and keeps what the harness needs of it
pub(crate) struct Observer {
    stations: [StationView; 2],
    /// the fragments the channel sends, from either outstation
    reassembly: Reassembly,
    /// the largest solicited and unsolicited responses the outstations are configured to send
    max_response: [usize; 2],
    /// the most times the outstations send an unsolicited response again, if there's a limit
    max_retries: Option<usize>,
    /// whether the outstations support unsolicited responses
    unsolicited: bool,
    /// the link replies the frames the current run read call for, if the harness knows them all
    owed: Option<Vec<Owed>>,
    /// the link replies sent in the current run: from which outstation, to whom, and the function
    replies: Vec<(usize, u16, u8)>,
    /// the responses sent in the current run
    sent: Vec<SentResponse>,
}

/// A response an outstation sent
#[derive(Copy, Clone, Debug)]
pub(crate) struct SentResponse {
    /// the index of the outstation that sent it
    pub(crate) station: usize,
    /// the link address it went to
    pub(crate) destination: u16,
    pub(crate) control: Control,
    pub(crate) iin: Iin,
    /// whether it was built now, rather than sent again
    pub(crate) fresh: bool,
}

/// One outstation, as the harness sees it
struct StationView {
    record: Rc<RefCell<Record>>,
    /// the solicited and the unsolicited responses it may send again, to tell a response built
    /// now from one sent again: the last of its kind it keeps, and those after it that may answer
    /// a request of a function it doesn't implement, which it answers without keeping the
    /// answer. A session's end forgets the responses an outstation could send again
    resendable: [Vec<Vec<u8>>; 2],
    /// the control field of its last solicited and its last unsolicited response
    last: [Option<Control>; 2],
    /// the sequences, a bit for each, of the READs it was sent in the session that may ask for
    /// more than events, and aren't among `iin_reads`, which it may answer later, as it does a
    /// deferred READ
    static_reads: u16,
    /// the sequences, a bit for each, of the READs of events only it was sent in the session
    event_reads: u16,
    /// the sequences, a bit for each, of the READs of g80v1 ranges only it was sent in the
    /// session, each with one READ, which `iin_read` holds at its sequence
    iin_reads: u16,
    iin_read: [IinRead; 16],
    /// the sequences, a bit for each, of the requests other than READs the current run may
    /// deliver it, which may be answered with objects, as a SELECT is
    other_requests: u16,
    /// the sequences, a bit for each, of the requests of functions it doesn't implement the
    /// current run may deliver it
    unknown_requests: u16,
    /// whether it may have been sent requests the harness doesn't know in the session
    anything_sent: bool,
    /// whether the series of solicited fragments it sends last answers a READ of events only
    events_only: bool,
    /// whether a broadcast may have reached it since it last reported one
    broadcast_unreported: bool,
    /// whether a broadcast that asks for a confirm may have reached it, so IIN1.0 may stay set
    /// until a confirm
    broadcast_confirm_possible: bool,
    /// whether ENABLE_UNSOLICITED may have reached it
    enable_possible: bool,
    /// its last unsolicited response with events, and how many times it was sent again since
    unsolicited: Option<(Vec<u8>, usize)>,
    /// how many events its last solicited and its last unsolicited response carried, if the
    /// harness walked them
    events_in_last: [Option<usize>; 2],
    /// how many events the responses a confirm may confirm carried when the run began, if the
    /// harness knows
    confirmable: Option<usize>,
}

impl Observer {
    pub(crate) fn new(
        records: [Rc<RefCell<Record>>; 2],
        max_response: [usize; 2],
        max_retries: Option<usize>,
        unsolicited: bool,
    ) -> Self {
        Self {
            stations: records.map(StationView::new),
            reassembly: Reassembly::default(),
            max_response,
            max_retries,
            unsolicited,
            owed: None,
            replies: Vec::new(),
            sent: Vec::new(),
        }
    }

    /// A session begins
    pub(crate) fn begin_session(&mut self) {
        self.reassembly = Reassembly::default();
        for view in &mut self.stations {
            view.resendable = [Vec::new(), Vec::new()];
            view.static_reads = 0;
            view.event_reads = 0;
            view.iin_reads = 0;
            view.anything_sent = false;
            view.events_only = false;
        }
    }

    /// A run of the channel begins, which reads frames that call for the link replies `owed`, if
    /// the harness knows them all
    pub(crate) fn begin_run(&mut self, owed: Option<Vec<Owed>>) {
        self.owed = owed;
        self.replies.clear();
        self.sent.clear();
        for view in &mut self.stations {
            view.record.borrow_mut().begin_run();
            view.confirmable = view.confirmable();
        }
    }

    /// The harness sent something that may be a broadcast, one that asks for a confirm if
    /// `confirm_possible`
    pub(crate) fn may_have_broadcast(&mut self, confirm_possible: bool) {
        for view in &mut self.stations {
            view.broadcast_unreported = true;
            view.broadcast_confirm_possible |= confirm_possible;
        }
    }

    /// The harness sent something that may enable unsolicited responses of `station`
    pub(crate) fn may_have_enabled(&mut self, station: usize) {
        self.stations[station].enable_possible = true;
    }

    /// The current run may deliver `station` the request `delivery`
    pub(crate) fn may_deliver(&mut self, station: usize, delivery: &Delivery) {
        let Delivery {
            control,
            function,
            objects,
            ..
        } = delivery;
        let (seq, objects) = (control.map(|x| x.seq), objects.as_deref());
        let view = &mut self.stations[station];
        let seqs = seq.map_or(u16::MAX, |seq| 1 << seq);
        match *function {
            Some(READ) if objects.is_some_and(reads_only_events) => view.event_reads |= seqs,
            Some(READ) => match (seq, objects.and_then(reads_only_iin)) {
                (Some(seq), Some(read)) => view.read_iin(seq, read),
                _ => view.static_reads |= seqs,
            },
            Some(function) if function == CONFIRM || NO_RESPONSE.contains(&function) => {}
            Some(function) if KnownFunction::is_known(function) => view.other_requests |= seqs,
            Some(_) => {
                view.other_requests |= seqs;
                view.unknown_requests |= seqs;
            }
            None => {
                view.static_reads |= seqs;
                view.other_requests |= seqs;
                view.unknown_requests |= seqs;
            }
        }
    }

    /// The harness may have sent requests it doesn't know in the session, READs of anything
    /// among them
    pub(crate) fn may_have_sent_anything(&mut self) {
        for view in &mut self.stations {
            view.static_reads = u16::MAX;
            view.anything_sent = true;
        }
    }

    /// A run of the channel ends: the requests it delivered were answered
    pub(crate) fn end_run(&mut self) {
        for view in &mut self.stations {
            view.other_requests = 0;
            view.unknown_requests = 0;
        }
    }

    /// The responses sent in the current run, or the last one
    pub(crate) fn sent(&self) -> &[SentResponse] {
        &self.sent
    }

    /// The control field of the last response of a kind that `station` sent
    pub(crate) fn last_response(&self, station: usize, unsolicited: bool) -> Option<Control> {
        self.stations[station].last[usize::from(unsolicited)]
    }

    /// How many events the responses of `station` that a confirm in the run may confirm carried,
    /// if the harness knows: its last solicited and last unsolicited response that asked for one
    pub(crate) fn confirmable(&self, station: usize) -> Option<usize> {
        self.stations[station].confirmable
    }

    /// Whether `control` confirms the last response of its kind that `station` sent, which
    /// asked for a confirm
    pub(crate) fn confirms_last(&self, station: usize, control: Control) -> bool {
        self.last_response(station, control.uns)
            .is_some_and(|last| last.con && last.seq == control.seq)
    }

    pub(crate) fn record(&self, station: usize) -> RefMut<'_, Record> {
        self.stations[station].record.borrow_mut()
    }

    /// Check a frame the channel sent in a session with `master`. ORACLE: it comes from one of
    /// the channel's outstations
    pub(crate) fn frame(&mut self, bytes: &[u8], master: u16) {
        let frame = Frame::from_core(bytes, false);
        let station = STATIONS
            .iter()
            .position(|address| *address == frame.source)
            .expect("a frame from an address the channel doesn't have");
        if !frame.is_primary() {
            self.check_reply(&frame, station);
        }
        if frame.is_user_data() {
            if let Some(fragment) = self.reassembly.push(&frame) {
                self.response(station, frame.destination, fragment, master);
            }
        } else if frame.is_primary() {
            // the channel's keep-alive
            assert_eq!(
                (station, frame.destination),
                (0, master),
                "a link status request from another outstation than the first, or to another master"
            );
        }
    }

    /// ORACLE: a link layer reply from `station` is an ACK or a LINK_STATUS that a frame the run
    /// read calls for, to its source from the outstation it reaches
    fn check_reply(&mut self, reply: &Frame, station: usize) {
        let function = reply.function();
        self.replies.push((station, reply.destination, function));
        let Some(owed) = &self.owed else {
            return;
        };
        assert!(
            owed.iter()
                .any(|x| (x.station, x.to, x.function) == (station, reply.destination, function)),
            "a link reply of function {function} from {} to {}, which no frame the run read calls \
             for",
            reply.source,
            reply.destination
        );
    }

    /// ORACLE: once a run ends, unless the session closed, each reply due for certain was sent,
    /// once, and none was sent more often than frames called for it
    pub(crate) fn check_replies(&self, closed: bool) {
        let Some(owed) = &self.owed else {
            return;
        };
        for due in owed {
            let key =
                |x: &Owed| (x.station, x.to, x.function) == (due.station, due.to, due.function);
            let certain = owed.iter().filter(|x| key(x) && x.certain).count();
            let allowed = owed.iter().filter(|x| key(x)).count();
            let sent = self
                .replies
                .iter()
                .filter(|x| **x == (due.station, due.to, due.function))
                .count();
            assert!(
                sent <= allowed && (closed || certain <= sent),
                "{sent} link replies of function {} from {} to {}, for {certain} due and {allowed} \
                 allowed",
                due.function,
                STATIONS[due.station],
                due.to
            );
        }
    }

    /// Check a response sent to `destination` in a session with `master`, walking its events
    /// if it carries nothing else: an unsolicited one, or a solicited one that answers a READ
    /// of events only. ORACLE: an unsolicited response comes only from an outstation that
    /// supports them, goes to the session's master, and has objects only once
    /// ENABLE_UNSOLICITED may have been sent
    fn response(&mut self, station: usize, destination: u16, fragment: Vec<u8>, master: u16) {
        let Response { control, iin } = Response::from_outstation(&fragment, self.max_response);
        if control.uns {
            assert!(
                self.unsolicited,
                "an unsolicited response from an outstation that doesn't support them"
            );
            assert_eq!(
                destination, master,
                "an unsolicited response to another master"
            );
        }
        let has_objects = fragment.len() > RESPONSE_HEADER_LENGTH;
        let view = &mut self.stations[station];
        let kind = usize::from(control.uns);
        let previous = view.last[kind];
        view.last[kind] = Some(control);
        if control.uns {
            view.check_retries(&fragment, has_objects, self.max_retries);
        }
        let fresh = !view.resendable[kind].contains(&fragment);
        if let Some(read) = view.answers_iin_read(control, fresh) {
            check_iin_read(&fragment, control, iin, read);
        }
        let events_only = control.uns || view.answers_events_only(control, fresh);
        view.events_in_last[kind] =
            events_only.then(|| view.check_events(&fragment[RESPONSE_HEADER_LENGTH..], fresh));
        let kept = control.uns || has_objects || !view.may_answer_unknown(control.seq);
        let resendable = &mut view.resendable[kind];
        if kept {
            *resendable = vec![fragment];
        } else if fresh {
            resendable.push(fragment);
        }
        check_series(control, previous, fresh);
        if control.uns && has_objects {
            assert!(
                view.enable_possible,
                "unsolicited events with no ENABLE_UNSOLICITED sent"
            );
        }
        if fresh {
            view.check_broadcast_reported(iin);
        }
        let record = Rc::clone(&view.record);
        self.check_iin(iin, &record.borrow(), fresh);
        record.borrow_mut().events.responded();
        self.sent.push(SentResponse {
            station,
            destination,
            control,
            iin,
            fresh,
        });
    }

    /// ORACLE: the IIN bits the harness can state without a model of the outstation
    fn check_iin(&self, iin: Iin, record: &Record, fresh: bool) {
        let application = Iin {
            iin1: iin.iin1 & (iin1::NEED_TIME | iin1::LOCAL_CONTROL | iin1::DEVICE_TROUBLE),
            iin2: iin.iin2 & iin2::CONFIG_CORRUPT,
        };
        assert_eq!(
            application, record.application_iin,
            "the application's IIN bits"
        );
        assert_eq!(iin.iin2 & iin2::RESERVED, 0, "a reserved IIN2 bit");
        if iin.iin2 & iin2::EVENT_BUFFER_OVERFLOW != 0 {
            assert!(
                record.events.ever_discarded(),
                "IIN2.3 with no event discarded"
            );
        }

        // a response sent again has the bits of when it was built, so the rest hold only for a
        // response built now
        if !fresh {
            return;
        }
        assert_eq!(
            iin.iin1 & iin1::DEVICE_RESTART != 0,
            !record.restart_cleared,
            "IIN1.7, with the restart indication cleared: {}",
            record.restart_cleared
        );
        if record.events.overflow_due() {
            assert_ne!(
                iin.iin2 & iin2::EVENT_BUFFER_OVERFLOW,
                0,
                "no IIN2.3 after an event was discarded"
            );
        }
        for (class, bit) in CLASS_BITS {
            if iin.iin1 & bit == 0 {
                continue;
            }
            assert!(
                record.events.may_report(class),
                "the class {class} bit with no event in the buffer it may report"
            );
        }
    }
}

/// ORACLE: a response built now to a READ of g80v1 ranges only is one fragment, which carries
/// the bits the READ names that exist, in the IIN of its own header, as a g80v1 object for each
/// run of consecutive indices, in ascending order, and has IIN2.2 if and only if the READ names
/// bits that don't exist; nothing else in it is unknown or unsupported
fn check_iin_read(fragment: &[u8], control: Control, iin: Iin, read: IinRead) {
    assert!(
        control.fir && control.fin,
        "a response to a READ of IIN bits in several fragments"
    );
    assert_eq!(
        fragment[RESPONSE_HEADER_LENGTH..],
        iin_objects(read.indices, iin),
        "the objects of a response to a READ of IIN bits {read:?}"
    );
    let errors = iin2::NO_FUNC_CODE_SUPPORT | iin2::OBJECT_UNKNOWN | iin2::PARAMETER_ERROR;
    let expected = if read.past_end {
        iin2::PARAMETER_ERROR
    } else {
        0
    };
    assert_eq!(
        iin.iin2 & errors,
        expected,
        "the error bits of a response to a READ of IIN bits {read:?}"
    );
}

/// ORACLE: a solicited fragment that isn't the last asks for a confirm, and one built now
/// without FIR continues the last solicited fragment with the next sequence; an unsolicited
/// response built now has the sequence after the last unsolicited one
fn check_series(control: Control, previous: Option<Control>, fresh: bool) {
    if !control.uns && !control.fin {
        assert!(
            control.con,
            "a fragment that isn't the last asks for no confirm"
        );
    }
    let Some(previous) = previous.filter(|_| fresh) else {
        assert!(
            control.uns || control.fir || !fresh,
            "a response begins without FIR"
        );
        return;
    };
    if control.uns {
        assert_eq!(
            control.seq,
            previous.next_seq(),
            "the sequence of an unsolicited response"
        );
    } else if !control.fir {
        assert!(!previous.fin, "a fragment without FIR after the last one");
        assert_eq!(
            control.seq,
            previous.next_seq(),
            "the sequence of the next fragment"
        );
    }
}

impl StationView {
    fn new(record: Rc<RefCell<Record>>) -> Self {
        Self {
            record,
            resendable: [Vec::new(), Vec::new()],
            last: [None; 2],
            static_reads: 0,
            event_reads: 0,
            iin_reads: 0,
            iin_read: [IinRead::default(); 16],
            other_requests: 0,
            unknown_requests: 0,
            anything_sent: false,
            events_only: false,
            broadcast_unreported: false,
            broadcast_confirm_possible: false,
            enable_possible: false,
            unsolicited: None,
            events_in_last: [None; 2],
            confirmable: None,
        }
    }

    /// How many events the last responses that asked for a confirm carried, if the harness
    /// walked them all
    fn confirmable(&self) -> Option<usize> {
        let mut events = 0;
        for (last, count) in self.last.iter().zip(self.events_in_last) {
            if last.is_some_and(|x| x.con) {
                events += count?;
            }
        }
        Some(events)
    }

    /// Whether a solicited response with `seq` and no objects may answer a request of a function
    /// the outstation doesn't implement
    fn may_answer_unknown(&self, seq: u8) -> bool {
        self.anything_sent || self.unknown_requests >> seq & 1 != 0
    }

    /// Whether a solicited response, built now if `fresh`, answers a READ of events only: the
    /// first fragment of a response built now has the sequence of the request it answers,
    /// which is a READ of events only if neither a READ that may ask for more nor another
    /// request that may be answered has that sequence; a fragment that continues a series, or
    /// is sent again, carries what the series does
    fn answers_events_only(&mut self, control: Control, fresh: bool) -> bool {
        if fresh && control.fir {
            let others = self.static_reads | self.iin_reads | self.other_requests;
            self.events_only = others >> control.seq & 1 == 0;
        }
        self.events_only
    }

    /// Note a READ of g80v1 ranges only with `seq`, which one READ of other ranges, or of more
    /// than IIN bits, with the same sequence leaves unknown
    fn read_iin(&mut self, seq: u8, read: IinRead) {
        let bit = 1 << seq;
        let index = usize::from(seq);
        if self.iin_reads & bit != 0 && self.iin_read[index] != read {
            self.static_reads |= bit;
        }
        self.iin_reads |= bit;
        self.iin_read[index] = read;
    }

    /// The READ of g80v1 ranges only that a solicited response answers, if the harness knows: a
    /// response built now whose first fragment has a sequence that no READ of more, no READ of
    /// events and no other request that may be answered has
    fn answers_iin_read(&self, control: Control, fresh: bool) -> Option<IinRead> {
        let others = self.static_reads | self.event_reads | self.other_requests;
        let answers = fresh
            && !control.uns
            && control.fir
            && self.iin_reads >> control.seq & 1 != 0
            && others >> control.seq & 1 == 0;
        answers.then(|| self.iin_read[usize::from(control.seq)])
    }

    /// Walk the `objects` of a response of events, returning how many it carries. ORACLE: in a
    /// response built now, each event is one outstanding, a different one for each, in the
    /// order of their occurrence, as its variation, the time and value of its update and the
    /// point's configuration call for: a relative time after a CTO of the time's quality, and
    /// the value as the variation converts it
    fn check_events(&self, objects: &[u8], fresh: bool) -> usize {
        let record = self.record.borrow();
        let mut matching = record.events.matching();
        walk_events(objects, |object| {
            // an event of a response sent again may have been cleared or discarded since
            if fresh {
                matching.take(&object);
            }
        })
    }

    /// ORACLE: an unsolicited response with events is sent again, unchanged, no more often than
    /// the retry limit. The null unsolicited response is repeated until it's confirmed
    fn check_retries(&mut self, fragment: &[u8], has_objects: bool, max_retries: Option<usize>) {
        match &mut self.unsolicited {
            Some((last, retries)) if has_objects && last == fragment => {
                *retries += 1;
                if let Some(max) = max_retries {
                    assert!(
                        *retries <= max,
                        "an unsolicited response sent {retries} times again, with {max} retries"
                    );
                }
            }
            unsolicited => *unsolicited = has_objects.then(|| (fragment.to_vec(), 0)),
        }
    }

    /// ORACLE: a response built now carries IIN1.0 only if a broadcast may have arrived since
    /// the outstation last reported one, unless a broadcast asking for a confirm keeps it set
    fn check_broadcast_reported(&mut self, iin: Iin) {
        if iin.iin1 & iin1::BROADCAST == 0 {
            return;
        }
        assert!(
            self.broadcast_unreported,
            "IIN1.0 again with no broadcast since it was reported"
        );
        if !self.broadcast_confirm_possible {
            self.broadcast_unreported = false;
        }
    }
}
