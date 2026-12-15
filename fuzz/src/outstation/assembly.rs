// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The fragments the segments the harness sent may complete
//!
//! This bounds what reassembly can deliver rather than modelling it: a fragment begins with a
//! segment with FIR and ends with one with FIN. While the harness knows every segment of a
//! series reached the transport layer in sequence, it knows the fragment; once a segment may
//! have been dropped, repeated or out of sequence, it knows only how each fragment that may
//! still be open begins, which is all the checks need: the requester, the destination, and the
//! request's control field and function.

use crate::wire::{Control, Segment};

/// The most series that may be open at once before the harness stops tracking them
const MAX_OPEN: usize = 8;

/// The bytes of a request header: the control field and the function
const REQUEST_HEADER_LENGTH: usize = 2;

/// What the transport layer may hold of the segments the harness sent
pub(crate) struct Assembly {
    state: State,
    /// the largest fragment the transport layer reassembles
    max_fragment: usize,
}

enum State {
    /// no fragment is open
    Idle,
    /// every segment of the open fragment reached the transport layer, in sequence
    Clean(Series),
    /// any of these fragments may be open, or none
    Uncertain(Vec<Delivery>),
    /// raw bytes may have opened anything
    Unknown,
}

struct Series {
    source: u16,
    destination: u16,
    /// the sequence of the next segment
    next: u8,
    fragment: Vec<u8>,
}

/// A request a run may deliver to the outstations: who sent it where, its control field and
/// function, if the fragment is long enough to have them, and its objects, if the harness knows
/// the whole fragment
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Delivery {
    pub(crate) source: u16,
    pub(crate) destination: u16,
    pub(crate) control: Option<Control>,
    pub(crate) function: Option<u8>,
    pub(crate) objects: Option<Vec<u8>>,
}

impl Series {
    /// The request that begins as the series does, with its objects if it's `whole`
    fn delivery(&self, whole: bool) -> Delivery {
        let objects = self
            .fragment
            .get(REQUEST_HEADER_LENGTH..)
            .unwrap_or_default();
        Delivery {
            source: self.source,
            destination: self.destination,
            control: self.fragment.first().copied().map(Control::from_byte),
            function: self.fragment.get(1).copied(),
            objects: whole.then(|| objects.to_vec()),
        }
    }
}

impl Assembly {
    pub(crate) fn new(max_fragment: usize) -> Self {
        Self {
            state: State::Idle,
            max_fragment,
        }
    }

    /// A session ends, which forgets what the transport layer received
    pub(crate) fn reset(&mut self) {
        self.state = State::Idle;
    }

    /// Bytes reached the link layer that may hold any frames
    pub(crate) fn lost(&mut self) {
        self.state = State::Unknown;
    }

    /// `segment`, from `source` to `destination`, reached the transport layer if `certain`, or may
    /// have. Adds the requests it may complete to `delivered`, and returns false if it may
    /// complete anything
    pub(crate) fn segment(
        &mut self,
        source: u16,
        destination: u16,
        segment: &Segment,
        certain: bool,
        delivered: &mut Vec<Delivery>,
    ) -> bool {
        if segment.fir {
            self.first(source, destination, segment, certain, delivered);
        } else {
            self.next(source, destination, segment, certain, delivered);
        }
        !(segment.fin && !segment.fir && matches!(self.state, State::Unknown))
    }

    /// A segment with FIR, which begins a fragment, dropping the one that's open
    fn first(
        &mut self,
        source: u16,
        destination: u16,
        segment: &Segment,
        certain: bool,
        delivered: &mut Vec<Delivery>,
    ) {
        let series = Series {
            source,
            destination,
            next: segment.next_seq(),
            fragment: segment.data.clone(),
        };
        if !certain {
            // it began a fragment, or nothing changed
            let head = series.delivery(false);
            if segment.fin {
                delivered.push(head);
                self.demote();
            } else {
                self.add_open(head);
            }
            return;
        }
        assert!(
            series.fragment.len() <= self.max_fragment,
            "a first segment longer than the receive buffer"
        );
        if segment.fin {
            delivered.push(series.delivery(true));
            self.state = State::Idle;
        } else {
            self.state = State::Clean(series);
        }
    }

    /// A segment without FIR, which continues the open fragment if it follows its last segment
    fn next(
        &mut self,
        source: u16,
        destination: u16,
        segment: &Segment,
        certain: bool,
        delivered: &mut Vec<Delivery>,
    ) {
        match &mut self.state {
            State::Idle => {}
            State::Clean(series) => {
                let follows = certain
                    && series.source == source
                    && series.destination == destination
                    && series.next == segment.seq;
                if follows && series.fragment.len() + segment.data.len() > self.max_fragment {
                    // too long to reassemble, so it's dropped
                    self.state = State::Idle;
                    return;
                }
                if !follows {
                    let head = series.delivery(false);
                    if segment.fin {
                        delivered.push(head.clone());
                    }
                    self.state = State::Uncertain(vec![head]);
                    return;
                }
                series.fragment.extend_from_slice(&segment.data);
                series.next = segment.next_seq();
                if segment.fin {
                    delivered.push(series.delivery(true));
                    self.state = State::Idle;
                }
            }
            State::Uncertain(heads) => {
                if segment.fin {
                    delivered.extend(heads.iter().cloned());
                }
            }
            State::Unknown => {}
        }
    }

    /// What was open may be open, or nothing
    fn demote(&mut self) {
        if let State::Clean(series) = &self.state {
            self.state = State::Uncertain(vec![series.delivery(false)]);
        }
    }

    /// A fragment that begins with `head` may be open, besides what was
    fn add_open(&mut self, head: Delivery) {
        let mut heads = match std::mem::replace(&mut self.state, State::Idle) {
            State::Idle => Vec::new(),
            State::Clean(series) => vec![series.delivery(false)],
            State::Uncertain(heads) => heads,
            State::Unknown => {
                self.state = State::Unknown;
                return;
            }
        };
        if !heads.contains(&head) {
            heads.push(head);
        }
        self.state = if heads.len() > MAX_OPEN {
            State::Unknown
        } else {
            State::Uncertain(heads)
        };
    }
}
