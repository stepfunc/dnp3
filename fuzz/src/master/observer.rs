// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The checks of what the master sends, against what the harness's outstations sent it

use super::answer::Request;
use super::case::{MasterCase, MASTER, SOURCES, STATIONS};
use super::parse::check_objects;
use crate::wire::{
    Control, Frame, Reassembly, Secondary, Segmenter, CONFIRM, DIR, DIRECT_OPERATE_NR, OPERATE,
    OUTSTATION_USER_DATA, PRM, RESPONSE, SELECT, UNSOLICITED_RESPONSE,
};

/// What passed between the master and one of the harness's outstations
pub(crate) struct Station {
    /// the last request the master sent it
    pub(crate) last_request: Option<Request>,
    /// the sequence and function of the first request of the task that started, until it sends
    /// one
    first: Option<(u8, u8)>,
    /// the responses the outstation sent since the master last waited that asked to be
    /// confirmed: their sequence and UNS bit
    confirmable: Vec<(u8, bool)>,
    /// the confirms the master owes: of the fragments that asked for one, that a handler was
    /// told of or that the application was told were duplicates, and that it didn't confirm
    /// yet. Their sequence and UNS bit
    owed: Vec<(u8, bool)>,
    /// the solicited responses the outstation sent the master since its last request: their
    /// sequence and FIN bit
    answers: Vec<(u8, bool)>,
    /// the sequence of the last solicited and of the last unsolicited response it sent
    last_response: Option<u8>,
    last_unsolicited: Option<u8>,
    pub(crate) segmenter: Segmenter,
}

impl Default for Station {
    fn default() -> Self {
        Self {
            last_request: None,
            first: None,
            confirmable: Vec::new(),
            owed: Vec::new(),
            answers: Vec::new(),
            last_response: None,
            last_unsolicited: None,
            segmenter: Segmenter::new(OUTSTATION_USER_DATA),
        }
    }
}

/// The checks of what the master sends
pub(crate) struct Observer {
    reassembly: Reassembly,
    /// [`STATIONS`], then the outstation the master has no association with
    pub(crate) stations: [Station; 4],
    /// which of [`STATIONS`] the master has an association with
    associations: [bool; 3],
    /// the station the master last sent a request to
    pub(crate) last_requested: usize,
    /// who last reset the master's link, as the frames the harness sent tell
    link: Secondary,
    /// the link replies the primary frames the harness sent since the master last waited call
    /// for: to whom, and their function
    replies: Vec<(u16, u8)>,
    /// whether the session has read only whole frames the harness built: no bytes that could
    /// hold frames, or parts of them, it didn't build
    pub(crate) whole_frames: bool,
    /// whether the session has read bytes the harness didn't build as frames, which may close
    /// it
    pub(crate) garbage: bool,
    /// the solicited responses the harness sent that the master hasn't read all of: the
    /// station, sequence and FIN bit
    unread: Vec<(usize, u8, bool)>,
    /// the master's transmit buffer: the largest request it may send
    max_request: usize,
    /// the master's receive buffer: the largest response it may accept
    pub(crate) max_response: usize,
}

impl Observer {
    pub(crate) fn new(config: &MasterCase) -> Self {
        Self {
            reassembly: Reassembly::default(),
            stations: Default::default(),
            associations: [false; 3],
            last_requested: 0,
            link: Secondary::NotReset,
            replies: Vec::new(),
            whole_frames: true,
            garbage: false,
            unread: Vec::new(),
            max_request: config.tx_buffer().value(),
            max_response: config.rx_buffer(),
        }
    }

    pub(crate) fn begin_session(&mut self) {
        self.reassembly = Reassembly::default();
        self.unread.clear();
        self.link = Secondary::NotReset;
        self.whole_frames = true;
        self.garbage = false;
        self.end_run();
    }

    /// The master waited: what it didn't answer, it doesn't owe
    pub(crate) fn end_run(&mut self) {
        self.replies.clear();
        for station in &mut self.stations {
            station.confirmable.clear();
            station.owed.clear();
        }
    }

    /// ORACLE: once the master waits, it sent each link reply the frames it read called for,
    /// and each confirm it owes an outstation it has an association with
    pub(crate) fn check_wait(&self) {
        if let Some((to, function)) = self.replies.first() {
            panic!(
                "no link reply of function {function} to {to}, which sent a frame that calls for \
                 one"
            );
        }
        for (station, state) in self.stations.iter().enumerate() {
            if let Some((seq, uns)) = state.owed.first() {
                panic!(
                    "no confirm with sequence {seq} and UNS {uns} to {}, of a fragment a handler \
                     or the application was told of",
                    SOURCES[station]
                );
            }
        }
    }

    /// A new association begins with `station`, whose requests may begin with any sequence
    pub(crate) fn new_association(&mut self, station: usize) {
        self.associations[station] = true;
        self.stations[station].last_request = None;
    }

    /// The association with `station` was removed: the master owes it nothing
    pub(crate) fn removed(&mut self, station: usize) {
        self.associations[station] = false;
        self.stations[station].owed.clear();
    }

    /// The harness sent the master a frame with `control` and no user data from `source`
    pub(crate) fn sent_link_frame(&mut self, control: u8, source: u16) {
        if self.whole_frames && control & (DIR | PRM) == PRM {
            if let Some(reply) = self.link.read(control, source) {
                self.replies.push((source, reply.function));
            }
        }
    }

    /// The outstation `station` sent the master a fragment with `function` and `control`
    pub(crate) fn sent_response(&mut self, station: usize, function: u8, control: Control) {
        if function == RESPONSE {
            self.unread.push((station, control.seq, control.fin));
        }
        let station = &mut self.stations[station];
        match function {
            RESPONSE => station.last_response = Some(control.seq),
            UNSOLICITED_RESPONSE => station.last_unsolicited = Some(control.seq),
            _ => {}
        }
        if control.con {
            station.confirmable.push((control.seq, control.uns));
        }
    }

    /// The master read all the harness sent: a request it sends from now on follows the
    /// responses in it
    pub(crate) fn read_all(&mut self) {
        for (station, seq, fin) in self.unread.drain(..) {
            self.stations[station].answers.push((seq, fin));
        }
    }

    /// A handler of `station` was told of a fragment with `control`, or the application that
    /// it was a duplicate: the master owes it a confirm if it asked for one
    pub(crate) fn delivered(&mut self, station: usize, control: u8) {
        let control = Control::from_byte(control);
        if control.con {
            self.stations[station].owed.push((control.seq, control.uns));
        }
    }

    /// Check the frame `bytes`, which the master sent while a read ran at `reading`, if one did.
    /// ORACLE: it's from the master's address; a primary frame is user data or a link status
    /// request, without FCB or FCV; a secondary one is an ACK or LINK_STATUS
    pub(crate) fn frame(&mut self, bytes: &[u8], reading: Option<usize>) {
        let frame = Frame::from_core(bytes, true);
        assert_eq!(frame.source, MASTER, "a frame from another address");
        if !frame.is_primary() {
            self.reply(&frame);
            return;
        }
        let station = self.station_of(frame.destination);
        if !frame.is_user_data() {
            return;
        }
        if let Some(fragment) = self.reassembly.push(&frame) {
            self.fragment(station, &fragment, reading == Some(station));
        }
    }

    /// ORACLE: a link reply is an ACK or a LINK_STATUS that a primary frame the master read since
    /// it last waited calls for, to its source, and each is sent once
    fn reply(&mut self, frame: &Frame) {
        let function = frame.function();
        if !self.whole_frames {
            return;
        }
        let owed = self
            .replies
            .iter()
            .position(|x| *x == (frame.destination, function));
        match owed {
            Some(index) => {
                self.replies.remove(index);
            }
            None => panic!(
                "a link reply of function {function} to {}, which no frame the master read calls \
                 for",
                frame.destination
            ),
        }
    }

    /// ORACLE: the master initiates frames only to an outstation it has an association with
    fn station_of(&self, destination: u16) -> usize {
        let station = STATIONS.iter().position(|x| *x == destination);
        match station {
            Some(station) if self.associations[station] => station,
            _ => {
                panic!("the master sent a frame to {destination}, which it has no association with")
            }
        }
    }

    /// ORACLE: a fragment from the master fits its transmit buffer, and is a request in one
    /// fragment that doesn't ask for a confirm, or a confirm. A confirm has no objects and goes to
    /// a response the outstation sent since the master last waited that asked for one, with its
    /// sequence and UNS bit; one of an unsolicited response, or of a fragment of a read that runs,
    /// only to a fragment it owes a confirm, once
    fn fragment(&mut self, station: usize, fragment: &[u8], reading: bool) {
        assert!(
            fragment.len() >= 2,
            "a fragment shorter than a request header"
        );
        assert!(
            fragment.len() <= self.max_request,
            "a request of {} bytes, with a transmit buffer of {}",
            fragment.len(),
            self.max_request
        );
        let control = Control::from_byte(fragment[0]);
        assert!(control.fir && control.fin, "a request in several fragments");
        assert!(!control.con, "a request that asks for a confirm");
        let function = fragment[1];
        if function != CONFIRM {
            self.request(station, control, function, Some(&fragment[2..]));
            return;
        }
        assert_eq!(fragment.len(), 2, "a confirm with objects");
        if !self.whole_frames {
            return;
        }
        let key = (control.seq, control.uns);
        let state = &mut self.stations[station];
        if control.uns || reading {
            match state.owed.iter().position(|x| *x == key) {
                Some(index) => {
                    state.owed.remove(index);
                }
                None => panic!(
                    "a confirm with sequence {} and UNS {} of a fragment no handler was told of",
                    control.seq, control.uns
                ),
            }
        }
        match state.confirmable.iter().position(|x| *x == key) {
            Some(index) => {
                state.confirmable.remove(index);
            }
            None => panic!(
                "a confirm with sequence {} and UNS {} to {}, which sent no such response",
                control.seq, control.uns, SOURCES[station]
            ),
        }
    }

    /// ORACLE: a request has no UNS and the sequence after the last one the outstation was sent;
    /// the first of a task has the sequence and function its start reported; an OPERATE follows
    /// a SELECT with the same objects; and its objects, if they were all sent, parse as object
    /// headers
    fn request(&mut self, station: usize, control: Control, function: u8, objects: Option<&[u8]>) {
        assert!(!control.uns, "a request with UNS");
        let state = &mut self.stations[station];
        let seq = control.seq;
        if let Some(last) = &state.last_request {
            assert_eq!(
                seq,
                last.seq.wrapping_add(1) & 0x0F,
                "request sequence after {} to {}",
                last.seq,
                SOURCES[station]
            );
        }
        if let Some(first) = state.first.take() {
            assert_eq!((seq, function), first, "the first request of a task");
        }
        if let Some(objects) = objects {
            if function == OPERATE {
                let select = state.last_request.as_ref().filter(|x| x.function == SELECT);
                assert_eq!(
                    select.map(|x| &x.objects[..]),
                    Some(objects),
                    "an OPERATE without its SELECT's objects"
                );
            }
            check_objects(function, objects);
        }
        state.last_request = Some(Request {
            seq,
            function,
            objects: objects.unwrap_or_default().to_vec(),
        });
        state.answers.clear();
        self.last_requested = station;
    }

    /// The master abandoned the transmission whose next frame is `bytes`, which it didn't send
    pub(crate) fn abandoned(&mut self, bytes: &[u8]) {
        let frame = Frame::from_core(bytes, true);
        if !frame.is_user_data() {
            return;
        }
        let begun = self.reassembly.abandon(&frame);
        self.begun(frame.destination, &begun);
    }

    /// The master abandoned the transmission open, if one is to `destination`, or to anywhere if
    /// it's `None`, after the last frame it sent of it
    pub(crate) fn abandoned_open(&mut self, destination: Option<u16>) {
        if let Some((to, begun)) = self.reassembly.close(destination) {
            self.begun(to, &begun);
        }
    }

    /// The master abandoned the fragment to `destination` it began with `begun`: a request whose
    /// first frame it offered keeps its sequence
    fn begun(&mut self, destination: u16, begun: &[u8]) {
        let station = STATIONS.iter().position(|x| *x == destination);
        if let (Some(station), [control, function, ..]) = (station, begun) {
            if *function != CONFIRM {
                self.request(station, Control::from_byte(*control), *function, None);
            }
        }
    }

    pub(crate) fn task_started(&mut self, station: usize, seq: u8, function: u8) {
        self.stations[station].first = Some((seq, function));
    }

    /// ORACLE: a task succeeds with the sequence of a final response the outstation sent since
    /// the last request, unless its function is never answered; one that isn't a read with the
    /// sequence of its last request
    pub(crate) fn task_succeeded(&mut self, station: usize, read: bool, function: u8, seq: u8) {
        let state = &self.stations[station];
        if !read {
            let last = state.last_request.as_ref().map(|x| x.seq);
            assert_eq!(last, Some(seq), "a task succeeded with another sequence");
        }
        if self.whole_frames && function != DIRECT_OPERATE_NR {
            assert!(
                state.answers.contains(&(seq, true)),
                "a task succeeded with sequence {seq}, of no final response since its last \
                 request: {:?}",
                state.answers
            );
        }
    }

    pub(crate) fn task_cleared(&mut self, station: usize) {
        self.stations[station].first = None;
    }

    /// The sequence the next fragment of a response in several from `station` has
    pub(crate) fn next_response_seq(&self, station: usize) -> u8 {
        self.stations[station]
            .last_response
            .map_or(0, |x| x.wrapping_add(1))
    }

    /// The sequence of the last unsolicited response from `station`
    pub(crate) fn unsolicited_seq(&self, station: usize) -> Option<u8> {
        self.stations[station].last_unsolicited
    }
}
