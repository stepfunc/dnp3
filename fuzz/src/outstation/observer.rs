// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! What the outstations send, checked frame by frame and response by response

use std::cell::{RefCell, RefMut};
use std::collections::HashSet;
use std::rc::Rc;

use super::app::Record;
use super::case::{ApplicationIinCase, STATIONS};
use crate::wire::{iin1, iin2, Control, Frame, Iin, Reassembly, Response};

/// The IIN1 bit of each class of events
const CLASS_BITS: [(u8, u8); 3] = [
    (1, iin1::CLASS_1_EVENTS),
    (2, iin1::CLASS_2_EVENTS),
    (3, iin1::CLASS_3_EVENTS),
];

/// The bytes of a response header, which a response with objects is longer than
const RESPONSE_HEADER_LENGTH: usize = 4;

/// Checks what the channel sends, and keeps what the harness needs of it
pub(crate) struct Observer {
    stations: [StationView; 2],
    /// the largest response the outstations are configured to send
    max_response: usize,
    /// the IIN bits the application sets
    application_iin: Iin,
    /// whether the class of every event is the class the harness gave its point, which holds
    /// while the outstations refuse ASSIGN_CLASS
    classes_fixed: bool,
    /// whether anything sent to the channel may have been a broadcast
    may_have_broadcast: bool,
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
    /// whether it was built now, rather than sent again
    pub(crate) fresh: bool,
}

/// One outstation, as the harness sees it
struct StationView {
    record: Rc<RefCell<Record>>,
    reassembly: Reassembly,
    /// every response the outstation sent in the session, to tell a response built now from
    /// one sent again: a session's end forgets the responses an outstation could send again
    responses: HashSet<Vec<u8>>,
    /// the control field of its last solicited and its last unsolicited response
    last: [Option<Control>; 2],
    /// whether a broadcast may have reached it since it last reported one
    broadcast_unreported: bool,
    /// whether a broadcast that asks for a confirm may have reached it, so IIN1.0 may stay set
    /// until a confirm
    broadcast_confirm_possible: bool,
    /// whether ENABLE_UNSOLICITED may have reached it
    enable_possible: bool,
}

impl Observer {
    pub(crate) fn new(
        records: [Rc<RefCell<Record>>; 2],
        max_response: usize,
        application_iin: ApplicationIinCase,
        classes_fixed: bool,
    ) -> Self {
        let bit = |set: bool, bit: u8| if set { bit } else { 0 };
        Self {
            stations: records.map(StationView::new),
            max_response,
            application_iin: Iin {
                iin1: bit(application_iin.need_time, iin1::NEED_TIME)
                    | bit(application_iin.local_control, iin1::LOCAL_CONTROL)
                    | bit(application_iin.device_trouble, iin1::DEVICE_TROUBLE),
                iin2: bit(application_iin.config_corrupt, iin2::CONFIG_CORRUPT),
            },
            classes_fixed,
            may_have_broadcast: false,
            sent: Vec::new(),
        }
    }

    /// A session begins
    pub(crate) fn begin_session(&mut self) {
        for view in &mut self.stations {
            view.responses.clear();
        }
    }

    /// A run of the channel begins
    pub(crate) fn begin_run(&mut self) {
        self.sent.clear();
        for view in &self.stations {
            view.record.borrow_mut().begin_run();
        }
    }

    /// The harness sent something that may be a broadcast, one that asks for a confirm if
    /// `confirm_possible`
    pub(crate) fn may_have_broadcast(&mut self, confirm_possible: bool) {
        self.may_have_broadcast = true;
        for view in &mut self.stations {
            view.broadcast_unreported = true;
            view.broadcast_confirm_possible |= confirm_possible;
        }
    }

    /// The harness sent something that may enable unsolicited responses of `station`
    pub(crate) fn may_have_enabled(&mut self, station: usize) {
        self.stations[station].enable_possible = true;
    }

    /// The responses sent in the current run, or the last one
    pub(crate) fn sent(&self) -> &[SentResponse] {
        &self.sent
    }

    /// The control field of the last response of a kind that `station` sent
    pub(crate) fn last_response(&self, station: usize, unsolicited: bool) -> Option<Control> {
        self.stations[station].last[usize::from(unsolicited)]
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
        let frame = Frame::from_outstation(bytes);
        let station = STATIONS
            .iter()
            .position(|address| *address == frame.source)
            .expect("a frame from an address the channel doesn't have");
        if !frame.is_user_data() {
            return;
        }
        if let Some(fragment) = self.stations[station].reassembly.push(&frame.data) {
            self.response(station, frame.destination, fragment, master);
        }
    }

    /// Check a response sent to `destination` in a session with `master`. ORACLE: an
    /// unsolicited response goes to the session's master, and has objects only once
    /// ENABLE_UNSOLICITED may have been sent
    fn response(&mut self, station: usize, destination: u16, fragment: Vec<u8>, master: u16) {
        let Response { control, iin } = Response::from_outstation(&fragment, self.max_response);
        if control.uns {
            assert_eq!(
                destination, master,
                "an unsolicited response to another master"
            );
        }
        let has_objects = fragment.len() > RESPONSE_HEADER_LENGTH;
        let view = &mut self.stations[station];
        let previous = view.last[usize::from(control.uns)];
        view.last[usize::from(control.uns)] = Some(control);
        let fresh = view.responses.insert(fragment);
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
        self.sent.push(SentResponse {
            station,
            destination,
            control,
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
            application, self.application_iin,
            "the application's IIN bits"
        );
        assert_eq!(iin.iin2 & iin2::RESERVED, 0, "a reserved IIN2 bit");
        if iin.iin1 & iin1::BROADCAST != 0 {
            assert!(self.may_have_broadcast, "IIN1.0 with no broadcast sent");
        }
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
        if record.events.discarded_since_clear() {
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
            if self.classes_fixed {
                assert!(
                    record.events.any_outstanding_of(class),
                    "the class {class} bit with no class {class} event in the buffer"
                );
            } else {
                assert!(
                    record.events.any_outstanding(),
                    "a class bit with no event in the buffer"
                );
            }
        }
    }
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
            reassembly: Reassembly::default(),
            responses: HashSet::new(),
            last: [None; 2],
            broadcast_unreported: false,
            broadcast_confirm_possible: false,
            enable_possible: false,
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
