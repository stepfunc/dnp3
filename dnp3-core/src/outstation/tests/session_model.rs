// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! The outstation session against a model of its event buffer, IIN, sequence numbers and confirm
//! waits
//!
//! The model keeps every buffered event by id and state, the solicited and unsolicited confirm
//! waits with their deadlines, the unsolicited retry delay and hold, the enabled classes, the
//! restart IIN and the last broadcast. From those it predicts every response the outstation sends after each
//! input, and every information and confirm callback, in order:
//! - an update creates an event with the next id, evicting the oldest event of its class, whatever
//!   its type and state, when the class is full. In a class whose limit is 0 it creates none and
//!   takes no id;
//! - a response with events carries a non-empty prefix, oldest first, of the events selected for
//!   it: by the READ's headers, or every event of the enabled classes. The outstation chooses how
//!   many fit. A READ response has FIN once it carries the last of them, and CON if it carries
//!   events or isn't the last;
//! - IIN1.1-1.3 report the events that no response has carried since they were last returned to
//!   the buffer (IEEE 1815-2012 4.5.2-4.5.4), IIN1.7 stays set until the master clears it, and
//!   IIN2.3 is set by an eviction, at least in the next response built, and cleared once every
//!   class with a nonzero limit has room, by a confirm or before that response (4.5.12);
//! - only the confirm of a response, with its sequence number and UNS bit, before its timeout,
//!   deletes the response's events, each reported by `Cleared`, followed by the events left in each
//!   class and of each type. A timeout, a new request or a lost connection returns them to the
//!   buffer (Table 6-1);
//! - an unsolicited response is sent again byte for byte on timeout, up to the retry limit, and a
//!   new series waits for the retry delay. The null response is sent again with a new sequence
//!   number until it's confirmed. A DISABLE_UNSOLICITED during the wait ends it on timeout without
//!   a retry (TB2015-002a);
//! - with a hold, an event of an enabled class that no response carries starts to wait for a
//!   report when it arrives, its class is enabled, a timeout or a new connection returns it to
//!   the buffer, or the null response is confirmed. It joins the events already waiting, or as
//!   the first, starts a hold: it must go one hold later. Once the outstation is idle, a series
//!   must start by the earliest of those times, or as soon as the events waiting reach the count,
//!   and not before. The leftovers of a series that doesn't fit one response are due at once, so
//!   they go right after its confirm, whatever released the series, and the series after a retry
//!   delay isn't held (4.6.2.2). A held event can go sooner when the events held before it leave
//!   the queue (taken by a READ, returned and read again, disabled, or dropped when their class
//!   overflows) before the outstation looks again, after an input or at a deadline, since it
//!   then keeps their deadline; a READ of several fragments counts as taking its events until
//!   its last one. When new events start to wait in that case, the model accepts a series any
//!   time from when they started to wait, and checks only the latest;
//! - a repeated request other than a READ gets the stored response's bytes, and a
//!   repeated READ in the solicited confirm wait gets the current fragment's bytes and restarts the
//!   wait. Elsewhere a repeated READ is answered as a new one, a deliberate deviation. A request
//!   with the sequence number of the last one but other contents is a new request (Table 6-1 row
//!   18);
//! - a READ during the unsolicited confirm wait gets no response until the wait ends (Table 6-1 row
//!   25, TB2015-002a rule 16). A later READ replaces it and any other request discards it. While
//!   one is held, a timeout ends the wait without a retry. Once the wait ends, by its confirm or a
//!   timeout, the READ is answered from the events left, before the next unsolicited response, and
//!   only then becomes the last request a repeat matches;
//! - a request to a broadcast address gets no response, and sets IIN1.0 whether or not it's
//!   processed (4.5.1). IIN1.0 ends with the first response that carries it, solicited or
//!   unsolicited, unless the broadcast requires a confirm (Table 4-13; the optional-confirm address
//!   is taken as the one that doesn't). Then every solicited response asks for a confirm, and
//!   IIN1.0 ends only when the master confirms a response that carried it for that broadcast. A
//!   broadcast is otherwise handled as a request without a response: it ends the solicited confirm
//!   wait, discards a deferred READ and doesn't change what a repeat matches, and a processed
//!   DISABLE_UNSOLICITED ends the unsolicited retries. IIN1.0 stays across a new connection;
//! - in the unsolicited confirm wait, a solicited response that asks for a confirm awaits it until
//!   the next request, the end of the wait or its confirm timeout, and only that confirm in that
//!   time is processed, without a callback (Table 6-1 rows 20-30). A repeat that
//!   sends the response again awaits the confirm again.
//!
//! The outstation core runs on the synchronous core harness, which runs it until it waits after
//! each input, so the outstation has handled the input when the test looks at what it did. A new
//! connection is the core's reset, as the I/O loop does it when a connection drops. Time only moves
//! when the test advances the harness's clock, which polls the core at each deadline the core
//! returned on the way, in order, as an I/O loop sleeping until each one would. After each input
//! the test takes every response, with the time it was sent, and every callback, so the model
//! accepts no more than it expects, and checks that the clock and each send time agree with the
//! model's.
//!
//! The oracle is independent of the outstation: the model decodes the events in each response
//! itself, and builds every header, IIN bit and callback it expects from its own state. Its hold
//! keeps a window for each event from when it starts to wait, not the outstation's single hold
//! state, and where the outstation may send early, it checks only the upper bound. It numbers
//! the broadcasts and records which one each response asked a confirm for. Some request bytes, the
//! confirms and some response headers come from the harness builders, which are test code.
//!
//! The inputs are counter and analog events at four points each, READs of classes and types with
//! and without limits, DELAY_MEASURE, CLEAR_RESTART (a WRITE of IIN1.7), ENABLE and
//! DISABLE_UNSOLICITED, the same functions to each of the three broadcast addresses, requests with
//! the last request's sequence number, exact repeats, confirms (the one awaited, another sequence
//! number, the other kind), clock advances to, just before and just past the next deadline, and new
//! connections. The setup varies the confirm timeout, the retry delay and limit, the unsolicited
//! hold (none in half the cases) and its count, the limit of each class (sometimes 0), the
//! fragment sizes and whether broadcasts are processed. Besides single
//! inputs, runs of them reach cases that single inputs rarely do:
//! - a new request, a repeat or a broadcast in the solicited confirm wait, while an unsolicited
//!   response is due (Table 6-1 rows 15 and 18), including a READ whose response asks for no
//!   confirm, which the due response follows at once, and one whose confirm the due response waits
//!   for;
//! - a request and its repeat in the null unsolicited response's confirm wait and in the wait of
//!   one with events, and a READ held in the null response's wait, answered at its timeout and
//!   repeated in the next one;
//! - a repeat of a later fragment of a series, and of a middle one;
//! - a repeated READ that restarts the solicited confirm wait, then a step that ends at or past the
//!   deadline the READ set, where a wait that wasn't restarted would end, and before the one the
//!   repeat set, and the timeout at the latter;
//! - the timeout of an unsolicited confirm wait after a DISABLE_UNSOLICITED, direct or broadcast,
//!   and the next series after the retry delay, or the next null response, which reports the
//!   broadcast;
//! - a broadcast and a request in either order, often in a READ's solicited confirm wait or an
//!   unsolicited confirm wait, then a wait to the next deadline, a repeat, another request or the
//!   unsolicited confirm, and a solicited confirm: the confirm awaited in the unsolicited confirm
//!   wait, one after its timeout, one with another sequence number, one of an earlier response,
//!   and one after the wait ended.
//!
//! Not modelled: broadcast functions other than these (whose effects `broadcast.rs` checks) and
//! broadcasts whose objects don't parse, controls and select-before-operate, malformed and
//! unknown-function requests, class 0 and static data, other event types and variations, and link
//! status requests (keep-alive is off). Some cases are rare: in the unsolicited confirm wait, a
//! solicited confirm after the response's confirm timeout or with another sequence number, a
//! repeat after that timeout, and the confirm of an earlier response while a READ is held; and a
//! DISABLE_UNSOLICITED the outstation ignores in a wait with a retry left. Fixed op lists below pin
//! those. The others pin wire bytes, IIN and callback order for cases the property reaches, and
//! each also stands alone as a deterministic test.

#![expect(
    clippy::arithmetic_side_effects,
    reason = "the model adds small sequence numbers, ids, counts and millisecond times"
)]

use crate::app::Period;
use alloc::collections::VecDeque;
use core::ops::Range;
use core::time::Duration;

use proptest::prelude::*;

use crate::app::measurement::{AnalogInput, Counter, Flags, Time};
use crate::app::{BufferSize, FunctionCode};
use crate::link::header::BroadcastConfirmMode;
use crate::outstation::database::{
    Add, AnalogInputConfig, CounterConfig, Database, DatabaseConfig, EventBufferConfig, EventClass,
    Update, UpdateInfo, UpdateOptions,
};
use crate::outstation::tests::harness::*;
use crate::outstation::traits::BroadcastAction;
use crate::outstation::{ClassCount, PointType};
use crate::util::test_support::remove_at;

/// points of each kind, at indices 0 to 3
const POINTS: u16 = 4;

/// the flags of every event
const ONLINE: u8 = 0x01;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Counter,
    Analog,
}

impl Kind {
    /// the class of the point at `index`, 0 for class 1
    fn class(self, index: u16) -> u8 {
        let classes = match self {
            Kind::Counter => [0, 1, 2, 0],
            Kind::Analog => [1, 2, 0, 2],
        };
        classes[usize::from(index)]
    }

    /// the group of its events, read as variation 0 and reported as variation 1
    fn group(self) -> u8 {
        match self {
            Kind::Counter => 22,
            Kind::Analog => 32,
        }
    }

    fn point_type(self) -> PointType {
        match self {
            Kind::Counter => PointType::Counter,
            Kind::Analog => PointType::AnalogInput,
        }
    }
}

fn event_class(class: u8) -> EventClass {
    [EventClass::Class1, EventClass::Class2, EventClass::Class3][usize::from(class)]
}

#[derive(Copy, Clone, Debug, PartialEq)]
enum EventState {
    Unselected,
    /// selected for the response being built
    Selected,
    /// in a response that hasn't been confirmed
    Written,
}

/// an event in the buffer, whose value is its id plus one
#[derive(Copy, Clone, Debug)]
struct Buffered {
    id: u64,
    kind: Kind,
    index: u16,
    class: u8,
    state: EventState,
    /// with a hold, while the event is waiting to be reported unsolicited, when it may and when
    /// it must be
    due: Option<Due>,
}

/// When a held event may and must be reported unsolicited, in ms
#[derive(Copy, Clone, Debug)]
struct Due {
    /// the earliest a response may carry it: its latest, unless the outstation may take an
    /// earlier deadline for it
    earliest: u64,
    /// the latest the series that carries it may start, once the outstation is idle
    latest: u64,
}

/// an event object in a response
#[derive(Copy, Clone, Debug, PartialEq)]
struct EventObject {
    kind: Kind,
    index: u16,
    flags: u8,
    value: u64,
}

/// Decode the objects of a response that carries only g22v1 and g32v1 events, with 2-byte counts
/// and index prefixes
fn decode_events(mut bytes: &[u8]) -> Result<Vec<EventObject>, String> {
    let mut objects = Vec::new();
    while !bytes.is_empty() {
        let [
            group,
            variation,
            qualifier,
            count_low,
            count_high,
            rest @ ..,
        ] = bytes
        else {
            return Err(format!("the header is cut off: {bytes:02X?}"));
        };
        let kind = match (*group, *variation) {
            (22, 1) => Kind::Counter,
            (32, 1) => Kind::Analog,
            _ => return Err(format!("unexpected object g{group}v{variation}")),
        };
        if *qualifier != 0x28 {
            return Err(format!("unexpected qualifier {qualifier:#04X}"));
        }
        let count = u16::from_le_bytes([*count_low, *count_high]);
        if count == 0 {
            return Err("a header has no objects".to_string());
        }
        bytes = rest;
        for _ in 0..count {
            let [i0, i1, flags, v0, v1, v2, v3, rest @ ..] = bytes else {
                return Err(format!("the object is cut off: {bytes:02X?}"));
            };
            let raw = [*v0, *v1, *v2, *v3];
            let value = match kind {
                Kind::Counter => u64::from(u32::from_le_bytes(raw)),
                Kind::Analog => u64::try_from(i32::from_le_bytes(raw))
                    .map_err(|_| format!("negative analog value: {raw:02X?}"))?,
            };
            objects.push(EventObject {
                kind,
                index: u16::from_le_bytes([*i0, *i1]),
                flags: *flags,
                value,
            });
            bytes = rest;
        }
    }
    Ok(objects)
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub(super) enum ReadHeader {
    /// g60v2-v4 for the class, all events or a limited count
    Class(u8, Option<u8>),
    /// g22v0 or g32v0, all events or a limited count
    Type(Kind, Option<u8>),
}

impl ReadHeader {
    fn limit(self) -> Option<u8> {
        match self {
            ReadHeader::Class(_, limit) | ReadHeader::Type(_, limit) => limit,
        }
    }

    fn matches(self, event: &Buffered) -> bool {
        match self {
            ReadHeader::Class(class, _) => event.class == class,
            ReadHeader::Type(kind, _) => event.kind == kind,
        }
    }

    fn write(self, out: &mut Vec<u8>) {
        match self {
            ReadHeader::Class(class, _) => out.extend([60, class + 2]),
            ReadHeader::Type(kind, _) => out.extend([kind.group(), 0]),
        }
        match self.limit() {
            None => out.push(0x06),
            Some(count) => out.extend([0x07, count]),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Function {
    Read(Vec<ReadHeader>),
    DelayMeasure,
    /// WRITE of IIN1.7 to 0
    ClearRestart,
    EnableUnsolicited([bool; 3]),
    DisableUnsolicited([bool; 3]),
}

impl Function {
    fn code(&self) -> FunctionCode {
        match self {
            Function::Read(_) => FunctionCode::Read,
            Function::DelayMeasure => FunctionCode::DelayMeasure,
            Function::ClearRestart => FunctionCode::Write,
            Function::EnableUnsolicited(_) => FunctionCode::EnableUnsolicited,
            Function::DisableUnsolicited(_) => FunctionCode::DisableUnsolicited,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Request {
    pub(super) seq: u8,
    pub(super) function: Function,
}

impl Request {
    pub(super) fn bytes(&self) -> Vec<u8> {
        let control = 0xC0 | self.seq;
        match &self.function {
            Function::Read(headers) => {
                let mut bytes = vec![control, 0x01];
                for header in headers {
                    header.write(&mut bytes);
                }
                bytes
            }
            Function::DelayMeasure => delay_measure(self.seq).to_vec(),
            Function::ClearRestart => vec![control, 0x02, 80, 1, 0x00, 7, 7, 0x00],
            Function::EnableUnsolicited(named) => {
                super::harness::enable_unsolicited(self.seq, *named)
            }
            Function::DisableUnsolicited(named) => {
                super::harness::disable_unsolicited(self.seq, *named)
            }
        }
    }
}

/// the configuration of a case
#[derive(Copy, Clone, Debug)]
pub(super) struct Setup {
    pub(super) unsolicited: bool,
    /// broadcast requests are processed
    pub(super) broadcast: bool,
    pub(super) max_retries: Option<usize>,
    pub(super) confirm_ms: u64,
    pub(super) retry_ms: u64,
    /// the unsolicited hold, if any, and the count that ends it early, if any
    pub(super) hold_ms: Option<u64>,
    pub(super) count: Option<u16>,
    /// the most events of each class, which the counters and analogs of the class share
    pub(super) max_events: [u16; 3],
    pub(super) solicited_size: usize,
    pub(super) unsolicited_size: usize,
}

#[derive(Copy, Clone, Debug)]
enum Wait {
    Idle,
    /// the confirm of the fragment with `ecsn`, the last one in its series if `fin`
    Solicited {
        ecsn: u8,
        fin: bool,
        deadline: u64,
        /// the broadcast the response asked a confirm for
        reported: Option<u64>,
    },
    Unsolicited {
        seq: u8,
        null: bool,
        /// the retries left, `None` for no limit
        retries: Option<usize>,
        deadline: u64,
        /// a DISABLE_UNSOLICITED was processed during the wait
        disabled: bool,
        /// the broadcast the response asked a confirm for
        reported: Option<u64>,
        /// the confirm awaited of a solicited response sent during the wait
        solicited: Option<Awaited>,
    },
}

/// the confirm of a solicited response sent during the unsolicited confirm wait
#[derive(Copy, Clone, Debug)]
struct Awaited {
    ecsn: u8,
    deadline: u64,
    reported: Option<u64>,
}

#[derive(Copy, Clone, Debug, PartialEq)]
enum UnsolicitedState {
    NullRequired,
    /// the null response was confirmed and no retry delay is running
    Ready,
    /// the next series starts at the time, with no hold
    RetryDelay(u64),
}

#[derive(Clone, Debug)]
pub(super) enum Input {
    /// the session starts
    Start,
    /// updates of a point, one per id, each creating the event with that id unless the limit of
    /// its class is 0
    Update {
        kind: Kind,
        index: u16,
        ids: Range<u64>,
    },
    Request(Request),
    Broadcast(BroadcastConfirmMode, Request),
    Confirm {
        uns: bool,
        seq: u8,
    },
    Advance(u64),
    /// the connection drops and a new one starts
    Reconnect,
}

/// what the model predicts for an input, besides the responses
pub(super) struct Outcome {
    pub(super) callbacks: Vec<Event>,
    pub(super) updates: Vec<UpdateInfo>,
}

pub(super) struct Model {
    setup: Setup,
    now: u64,
    events: Vec<Buffered>,
    next_id: u64,
    overflow: bool,
    /// an event was evicted since the last response built
    unreported_overflow: bool,
    restart: bool,
    classes: [bool; 3],
    unsolicited: UnsolicitedState,
    next_unsolicited_seq: u8,
    wait: Wait,
    next_request_seq: u8,
    /// the request the master sent last
    last_request: Option<Request>,
    /// the request the outstation answered last, which a repeat matches
    last_valid: Option<Request>,
    /// the solicited response sent last
    last_solicited: Option<Vec<u8>>,
    /// the broadcast that response asked a confirm for
    last_reported: Option<u64>,
    /// the last broadcast received, while it's reported with IIN1.0: whether it requires a
    /// confirm, and its number
    broadcast: Option<(bool, u64)>,
    broadcasts: u64,
    /// the READ received during the unsolicited confirm wait, answered when the wait ends
    deferred: Option<(u8, Vec<ReadHeader>)>,
    /// the unsolicited response sent last
    last_unsolicited: Option<Vec<u8>>,
    /// the responses that the input made, in the order sent, each with the ms it was sent at
    writes: VecDeque<(u64, Vec<u8>)>,
    /// when the outstation last looked at its events, some waited for a report, or a READ of
    /// several fragments was taking some
    looked_busy: bool,
    callbacks: Vec<Event>,
    /// the input being checked, for failure messages
    context: String,
}

/// whether `response` is an unsolicited response
fn is_unsolicited(response: &[u8]) -> bool {
    response.get(1) == Some(&0x82)
}

fn next_seq(seq: u8) -> u8 {
    (seq + 1) % 16
}

fn previous_seq(seq: u8) -> u8 {
    (seq + 15) % 16
}

impl Model {
    pub(super) fn new(setup: Setup) -> Self {
        Self {
            setup,
            now: 0,
            events: Vec::new(),
            next_id: 0,
            overflow: false,
            unreported_overflow: false,
            restart: true,
            classes: [false; 3],
            unsolicited: UnsolicitedState::NullRequired,
            next_unsolicited_seq: 0,
            wait: Wait::Idle,
            next_request_seq: 0,
            last_request: None,
            last_valid: None,
            last_solicited: None,
            last_reported: None,
            broadcast: None,
            broadcasts: 0,
            deferred: None,
            last_unsolicited: None,
            writes: VecDeque::new(),
            looked_busy: false,
            callbacks: Vec::new(),
            context: String::new(),
        }
    }

    // ---- inputs ----

    /// The input for an op in the current state, or `None` if the op doesn't apply
    pub(super) fn resolve(&mut self, op: &Op) -> Option<Input> {
        match op {
            Op::Update { kind, index, count } => Some(Input::Update {
                kind: *kind,
                index: *index,
                ids: self.next_id..self.next_id + count,
            }),
            Op::Request(function) => {
                let seq = self.next_request_seq;
                self.next_request_seq = next_seq(seq);
                Some(Input::Request(Request {
                    seq,
                    function: function.clone(),
                }))
            }
            Op::Broadcast(mode, function) => {
                let seq = self.next_request_seq;
                self.next_request_seq = next_seq(seq);
                Some(Input::Broadcast(
                    *mode,
                    Request {
                        seq,
                        function: function.clone(),
                    },
                ))
            }
            Op::SameSeq(function) => Some(Input::Request(Request {
                seq: self.last_request.as_ref()?.seq,
                function: function.clone(),
            })),
            Op::Repeat => self.last_request.clone().map(Input::Request),
            Op::SolicitedConfirm(choice) => {
                let base = match self.wait {
                    Wait::Solicited { ecsn, .. } => ecsn,
                    _ => previous_seq(self.next_request_seq),
                };
                Some(Input::Confirm {
                    uns: *choice == ConfirmChoice::OtherKind,
                    seq: choice.seq(base),
                })
            }
            Op::UnsolicitedConfirm(choice) => {
                let base = match self.wait {
                    Wait::Unsolicited { seq, .. } => seq,
                    _ => previous_seq(self.next_unsolicited_seq),
                };
                Some(Input::Confirm {
                    uns: *choice != ConfirmChoice::OtherKind,
                    seq: choice.seq(base),
                })
            }
            Op::Advance(choice) => Some(Input::Advance(self.advance_ms(*choice))),
            Op::Reconnect => Some(Input::Reconnect),
        }
    }

    fn next_deadline(&self) -> Option<u64> {
        match self.wait {
            Wait::Solicited { deadline, .. } | Wait::Unsolicited { deadline, .. } => Some(deadline),
            Wait::Idle if !self.setup.unsolicited => None,
            Wait::Idle => match self.unsolicited {
                UnsolicitedState::RetryDelay(at) => Some(at).filter(|at| *at > self.now),
                UnsolicitedState::Ready => self
                    .held_window()
                    .map(|window| window.latest)
                    .filter(|latest| *latest > self.now),
                UnsolicitedState::NullRequired => None,
            },
        }
    }

    /// The deadline the outstation waits for, in a setup without a hold: its confirm timeout, the
    /// timeout of a solicited response's confirm awaited in the unsolicited confirm wait, or the
    /// end of the retry delay. Unlike [`Self::next_deadline`], it counts the awaited solicited
    /// confirm, which ends at its timeout without a callback
    pub(super) fn timer_deadline(&self) -> Option<u64> {
        assert_eq!(self.setup.hold_ms, None, "a hold may send early");
        match self.wait {
            Wait::Unsolicited {
                deadline,
                solicited,
                ..
            } => Some(
                solicited
                    .map(|awaited| awaited.deadline)
                    .filter(|awaited| *awaited > self.now)
                    .map_or(deadline, |awaited| awaited.min(deadline)),
            ),
            _ => self.next_deadline(),
        }
    }

    /// Whether the outstation awaits no confirm
    pub(super) fn is_idle(&self) -> bool {
        matches!(self.wait, Wait::Idle)
    }

    /// The most inputs the final drain takes. The drain adds no events, and the model requires
    /// each response to carry some of the events selected for it, so every confirm deletes at
    /// least one event but two. The first may confirm a response whose events were all evicted
    /// before the drain, or one that asked for a confirm only to report a broadcast. The other may
    /// confirm the null response, which a deferred READ's answer can hold back until then, or the
    /// DISABLE's response, which asks for a confirm to report a broadcast; not both, as the
    /// deferred READ's answer reports the broadcast and its confirm ends it. The DISABLE and the
    /// READ make two more inputs.
    pub(super) fn drain_limit(&self) -> usize {
        self.events.len() + 4
    }

    fn advance_ms(&self, choice: AdvanceChoice) -> u64 {
        let until = self.next_deadline().map(|deadline| deadline - self.now);
        choice.ms(until, self.setup.confirm_ms)
    }

    /// The input that moves the final drain on: confirm whatever is awaited, disable unsolicited
    /// responses, then READ every class until the buffer is empty
    pub(super) fn drain_op(&self) -> Option<Op> {
        Some(match self.wait {
            Wait::Unsolicited { .. } => Op::UnsolicitedConfirm(ConfirmChoice::Expected),
            Wait::Solicited { .. } => Op::SolicitedConfirm(ConfirmChoice::Expected),
            Wait::Idle if self.setup.unsolicited && self.classes.contains(&true) => {
                Op::Request(Function::DisableUnsolicited([true; 3]))
            }
            Wait::Idle if self.events.is_empty() => return None,
            Wait::Idle => Op::Request(read_every_class()),
        })
    }

    /// Apply an input to the model, checking the responses the outstation sent for it
    pub(super) fn apply(&mut self, input: &Input, writes: Vec<(u64, Vec<u8>)>) -> Outcome {
        self.context = format!("{input:?} at {} ms", self.now);
        self.writes = writes.into();
        self.callbacks.clear();
        let mut updates = Vec::new();

        match input {
            Input::Start => self.run_idle(),
            Input::Update { kind, index, ids } => {
                updates = self.update(*kind, *index, ids.clone());
                self.run_idle();
            }
            Input::Request(request) => {
                self.last_request = Some(request.clone());
                self.request(request.clone());
            }
            Input::Broadcast(mode, request) => self.broadcast(*mode, &request.function),
            Input::Confirm { uns, seq } => self.confirm(*uns, *seq),
            Input::Advance(ms) => self.advance(*ms),
            Input::Reconnect => self.reconnect(),
        }
        // the outstation looks at its events after the input; an advance does at each deadline
        if !matches!(input, Input::Advance(_)) {
            self.observe();
        }

        assert!(
            self.writes.is_empty(),
            "{}: unexpected responses {:02X?}",
            self.context,
            self.writes
        );
        Outcome {
            callbacks: core::mem::take(&mut self.callbacks),
            updates,
        }
    }

    // ---- the event buffer ----

    fn class_count(&self, class: u8) -> usize {
        self.events
            .iter()
            .filter(|event| event.class == class)
            .count()
    }

    fn max(&self, class: u8) -> usize {
        usize::from(self.setup.max_events[usize::from(class)])
    }

    /// a class whose limit is 0 is never full
    fn is_any_full(&self) -> bool {
        (0..3).any(|class| {
            let max = self.max(class);
            max > 0 && self.class_count(class) >= max
        })
    }

    fn update(&mut self, kind: Kind, index: u16, ids: Range<u64>) -> Vec<UpdateInfo> {
        let class = kind.class(index);
        if self.max(class) == 0 {
            // no event, and the ids are left for the next ones
            return ids.map(|_| UpdateInfo::NoEvent).collect();
        }
        let mut updates = Vec::new();
        for id in ids {
            assert_eq!(id, self.next_id);
            self.next_id += 1;
            let discarded = if self.class_count(class) >= self.max(class) {
                let oldest = self.events.iter().position(|event| event.class == class);
                oldest.map(|position| remove_at(&mut self.events, position))
            } else {
                None
            };
            self.events.push(Buffered {
                id,
                kind,
                index,
                class,
                state: EventState::Unselected,
                due: None,
            });
            updates.push(match discarded.map(|discarded| discarded.id) {
                Some(discarded) => {
                    self.overflow = true;
                    self.unreported_overflow = true;
                    UpdateInfo::Overflow {
                        created: id,
                        discarded,
                    }
                }
                None => UpdateInfo::Created(id),
            });
        }
        updates
    }

    /// return every event to the buffer, to be reported again
    fn reset(&mut self) {
        for event in &mut self.events {
            event.state = EventState::Unselected;
        }
    }

    /// Delete the events of a confirmed response, reporting each one and then the buffer that's
    /// left
    fn clear_written(&mut self) {
        self.callbacks.push(Event::BeginConfirm);
        let mut kept = Vec::new();
        for event in core::mem::take(&mut self.events) {
            if event.state == EventState::Written {
                self.callbacks.push(Event::Cleared(event.id));
            } else {
                kept.push(event);
            }
        }
        self.events = kept;
        self.update_overflow();
        let classes = ClassCount {
            num_class_1: self.class_count(0),
            num_class_2: self.class_count(1),
            num_class_3: self.class_count(2),
        };
        let remaining = Remaining::new(classes, |point_type| {
            self.events
                .iter()
                .filter(|event| event.kind.point_type() == point_type)
                .count()
        });
        self.callbacks.push(Event::EndConfirm(remaining));
    }

    /// the overflow ends once it's reported and no class is full
    fn update_overflow(&mut self) {
        if !self.unreported_overflow && !self.is_any_full() {
            self.overflow = false;
        }
    }

    // ---- responses ----

    fn write(&mut self, what: &str) -> Vec<u8> {
        match self.writes.pop_front() {
            Some((at, bytes)) => {
                assert_eq!(
                    at, self.now,
                    "{}: {what} sent at {at} ms, expected at {} ms: {bytes:02X?}",
                    self.context, self.now
                );
                bytes
            }
            None => panic!("{}: expected {what}, but nothing was sent", self.context),
        }
    }

    fn expect_write(&mut self, expected: &[u8], what: &str) {
        let actual = self.write(what);
        assert_eq!(
            actual, expected,
            "{}: {what}: got {actual:02X?}, expected {expected:02X?}",
            self.context
        );
    }

    /// the IIN of a response built now: the events not in this or an earlier unconfirmed response,
    /// the restart and the overflow
    fn iin(&self, iin2: u8) -> [u8; 2] {
        let mut iin1 = if self.restart { iin1::RESTART } else { 0 };
        for event in &self.events {
            if event.state != EventState::Written {
                iin1 |= 0x02 << event.class;
            }
        }
        let overflow = if self.overflow {
            iin2::EVENT_BUFFER_OVERFLOW
        } else {
            0
        };
        [iin1, iin2 | overflow]
    }

    /// The IIN of a response built now, with IIN1.0 while a broadcast is reported (4.5.1, Table
    /// 4-13). A broadcast that requires a confirm makes the response ask for one, and is reported
    /// until the master confirms a response that asked for it; any other ends with this response.
    /// Returns the broadcast this response asks a confirm for.
    fn response_iin(&mut self, iin2: u8) -> ([u8; 2], Option<u64>) {
        let [mut iin1, iin2] = self.iin(iin2);
        self.unreported_overflow = false;
        self.update_overflow();
        let mut reported = None;
        if let Some((mandatory, id)) = self.broadcast {
            iin1 |= iin1::BROADCAST;
            if mandatory {
                reported = Some(id);
            } else {
                self.broadcast = None;
            }
        }
        ([iin1, iin2], reported)
    }

    /// the master confirmed a response that asked a confirm for the broadcast `reported`
    fn confirmed(&mut self, reported: Option<u64>) {
        if reported.is_some() && self.broadcast.map(|(_, id)| id) == reported {
            self.broadcast = None;
        }
    }

    fn solicited_wait(&self, ecsn: u8, fin: bool, reported: Option<u64>) -> Wait {
        Wait::Solicited {
            ecsn,
            fin,
            deadline: self.now + self.setup.confirm_ms,
            reported,
        }
    }

    /// Check a response that carries the selected events, the oldest first, and mark the ones it
    /// carries written. Returns the response, how many events it carries and whether those are all
    /// of them.
    fn event_response(&mut self, max_size: usize, what: &str) -> (Vec<u8>, usize, bool) {
        let bytes = self.write(what);
        assert!(
            (4..=max_size).contains(&bytes.len()),
            "{}: {what} has {} bytes: {bytes:02X?}",
            self.context,
            bytes.len()
        );
        let objects = match decode_events(&bytes[4..]) {
            Ok(objects) => objects,
            Err(err) => panic!("{}: {what}: {err}: {bytes:02X?}", self.context),
        };
        let selected: Vec<usize> = (0..self.events.len())
            .filter(|position| self.events[*position].state == EventState::Selected)
            .collect();
        assert!(
            objects.len() <= selected.len() && (selected.is_empty() || !objects.is_empty()),
            "{}: {what} carries {} events of the {} selected: {bytes:02X?}",
            self.context,
            objects.len(),
            selected.len()
        );
        for (object, position) in objects.iter().zip(&selected) {
            let event = &mut self.events[*position];
            let expected = EventObject {
                kind: event.kind,
                index: event.index,
                flags: ONLINE,
                value: event.id + 1,
            };
            assert_eq!(*object, expected, "{}: {what}", self.context);
            event.state = EventState::Written;
        }
        (bytes, objects.len(), objects.len() == selected.len())
    }

    /// Check a fragment of the response to a READ. Returns the wait for its confirm, if it asks
    /// for one.
    fn solicited_fragment(&mut self, fir: bool, seq: u8) -> Wait {
        let (bytes, count, fin) =
            self.event_response(self.setup.solicited_size, "solicited response");
        let ([iin1, iin2], reported) = self.response_iin(0);
        let con = count > 0 || !fin || reported.is_some();
        let mut control = seq;
        for (bit, set) in [(0x80, fir), (0x40, fin), (0x20, con)] {
            if set {
                control |= bit;
            }
        }
        assert_eq!(
            bytes[..4],
            response_header(control, iin1, iin2),
            "{}: solicited response header: {bytes:02X?}",
            self.context
        );
        self.last_solicited = Some(bytes);
        self.last_reported = reported;
        if con {
            self.solicited_wait(seq, fin, reported)
        } else {
            Wait::Idle
        }
    }

    /// Check the response to a request other than a READ. Returns the wait for its confirm, if it
    /// asks for one.
    fn respond(&mut self, seq: u8, iin2: u8, objects: &[u8], what: &str) -> Wait {
        let ([iin1, iin2], reported) = self.response_iin(iin2);
        let expected = with_objects(solicited(seq, reported.is_some(), iin1, iin2), objects);
        self.expect_write(&expected, what);
        self.last_solicited = Some(expected);
        self.last_reported = reported;
        self.repeated_wait(seq)
    }

    /// the wait for the confirm of the response stored for a request other than a READ, if it asks
    /// for one, which a repeat of the request also waits for
    fn repeated_wait(&self, seq: u8) -> Wait {
        match self.last_reported {
            Some(_) => self.solicited_wait(seq, true, self.last_reported),
            None => Wait::Idle,
        }
    }

    // ---- the session ----

    /// Check the first fragment of the response to a READ. Returns the wait for its confirm, if it
    /// asks for one.
    fn read(&mut self, seq: u8, headers: &[ReadHeader]) -> Wait {
        // each READ starts its selection from a reset
        self.reset();
        for header in headers {
            let mut count = 0;
            for event in &mut self.events {
                if header
                    .limit()
                    .is_some_and(|limit| count >= usize::from(limit))
                {
                    break;
                }
                if event.state == EventState::Unselected && header.matches(event) {
                    event.state = EventState::Selected;
                    count += 1;
                }
            }
        }
        self.solicited_fragment(true, seq)
    }

    /// Enter the wait for the confirm of a solicited response, if it asks for one
    fn enter(&mut self, wait: Wait) {
        if let Wait::Solicited { ecsn, .. } = wait {
            self.callbacks.push(Event::EnterSolicitedConfirmWait(ecsn));
        }
        self.wait = wait;
    }

    fn enable_unsolicited(&mut self, enable: bool, named: [bool; 3]) {
        for (enabled, named) in self.classes.iter_mut().zip(named) {
            if named {
                *enabled = enable;
            }
        }
        if let Wait::Unsolicited { disabled, .. } = &mut self.wait {
            *disabled |= !enable;
        }
    }

    /// Answer a request in idle or in the unsolicited confirm wait. Returns the wait for the
    /// answer's confirm, if it asks for one.
    fn accept(&mut self, request: Request) -> Wait {
        let seq = request.seq;
        let repeat = self.last_valid.as_ref() == Some(&request);
        let wait = match &request.function {
            // a repeated READ is answered as a new one
            Function::Read(headers) => self.read(seq, headers),
            _ if repeat => {
                let Some(response) = self.last_solicited.clone() else {
                    panic!("{}: a repeat with no stored response", self.context)
                };
                self.expect_write(&response, "repeated response");
                self.repeated_wait(seq)
            }
            Function::DelayMeasure => self.respond(seq, 0, &g52v2(0), "DELAY_MEASURE response"),
            Function::ClearRestart => {
                self.restart = false;
                self.callbacks.push(Event::ClearRestartIIN);
                self.respond(seq, 0, &[], "WRITE response")
            }
            Function::EnableUnsolicited(named) | Function::DisableUnsolicited(named) => {
                let enable = matches!(request.function, Function::EnableUnsolicited(_));
                if !self.setup.unsolicited {
                    self.respond(
                        seq,
                        iin2::NO_FUNC_CODE_SUPPORT,
                        &[],
                        "unsupported ENABLE/DISABLE response",
                    )
                } else {
                    self.enable_unsolicited(enable, *named);
                    self.respond(seq, 0, &[], "ENABLE/DISABLE response")
                }
            }
        };
        self.last_valid = Some(request);
        wait
    }

    /// Table 6-1 rows 15 and 18: a new request ends the solicited confirm wait, returning its
    /// events to the buffer
    fn end_solicited_wait_for_a_new_request(&mut self) {
        if let Wait::Solicited { .. } = self.wait {
            self.callbacks.push(Event::SolicitedConfirmWaitNewRequest);
            self.reset();
            self.wait = Wait::Idle;
        }
    }

    fn request(&mut self, request: Request) {
        match self.wait {
            Wait::Solicited {
                ecsn,
                fin,
                reported,
                ..
            } if self.last_valid.as_ref() == Some(&request)
                && matches!(request.function, Function::Read(_)) =>
            {
                // a repeated READ: the same fragment again, and the wait starts over
                let Some(response) = self.last_solicited.clone() else {
                    panic!("{}: a solicited wait with no response", self.context)
                };
                self.expect_write(&response, "repeated READ response");
                self.wait = self.solicited_wait(ecsn, fin, reported);
            }
            // processed at once, before an unsolicited response
            Wait::Idle | Wait::Solicited { .. } => {
                self.end_solicited_wait_for_a_new_request();
                let wait = self.accept(request);
                self.enter(wait);
                self.run_idle();
            }
            // Table 6-1 rows 24-29: a READ waits for the end of the unsolicited confirm wait, any
            // other request discards it. Any request ends the wait for a solicited confirm, and an
            // answer that asks for one starts it again
            Wait::Unsolicited { .. } => {
                let awaited = match request {
                    Request {
                        seq,
                        function: Function::Read(headers),
                    } => {
                        self.deferred = Some((seq, headers));
                        None
                    }
                    request => {
                        self.deferred = None;
                        match self.accept(request) {
                            Wait::Solicited {
                                ecsn,
                                deadline,
                                reported,
                                ..
                            } => Some(Awaited {
                                ecsn,
                                deadline,
                                reported,
                            }),
                            _ => None,
                        }
                    }
                };
                if let Wait::Unsolicited { solicited, .. } = &mut self.wait {
                    *solicited = awaited;
                }
            }
        }
    }

    /// A broadcast gets no response, and sets IIN1.0 whether or not it's processed (4.5.1). It's
    /// handled as a new request that isn't answered: it ends the solicited confirm wait, and in
    /// the unsolicited confirm wait it discards a deferred READ and ends the wait for a solicited
    /// confirm. It doesn't change what a repeat matches. Processed, a DISABLE_UNSOLICITED in the
    /// unsolicited confirm wait ends its retries like any other. It reports what a direct copy
    /// would be told: ENABLE and DISABLE_UNSOLICITED are unsupported without unsolicited support.
    fn broadcast(&mut self, mode: BroadcastConfirmMode, function: &Function) {
        self.end_solicited_wait_for_a_new_request();
        if let Wait::Unsolicited { solicited, .. } = &mut self.wait {
            *solicited = None;
            self.deferred = None;
        }
        self.broadcasts += 1;
        self.broadcast = Some((mode == BroadcastConfirmMode::Mandatory, self.broadcasts));
        let action = match function {
            _ if !self.setup.broadcast => BroadcastAction::IgnoredByConfiguration,
            Function::ClearRestart => {
                self.restart = false;
                self.callbacks.push(Event::ClearRestartIIN);
                BroadcastAction::Processed
            }
            Function::EnableUnsolicited(named) | Function::DisableUnsolicited(named)
                if self.setup.unsolicited =>
            {
                let enable = matches!(function, Function::EnableUnsolicited(_));
                self.enable_unsolicited(enable, *named);
                BroadcastAction::Processed
            }
            // as a direct request is answered with IIN2.0 when unsolicited support is off
            Function::EnableUnsolicited(_)
            | Function::DisableUnsolicited(_)
            | Function::Read(_)
            | Function::DelayMeasure => BroadcastAction::UnsupportedFunction(function.code()),
        };
        self.callbacks
            .push(Event::BroadcastReceived(function.code(), action));
        self.run_idle();
    }

    fn confirm(&mut self, uns: bool, seq: u8) {
        match self.wait {
            Wait::Idle => self.callbacks.push(Event::UnexpectedConfirm(uns, seq)),
            Wait::Solicited {
                ecsn,
                fin,
                reported,
                ..
            } => {
                if uns {
                    self.callbacks.push(Event::UnexpectedConfirm(uns, seq));
                } else if seq != ecsn {
                    self.callbacks
                        .push(Event::WrongSolicitedConfirmSeq(ecsn, seq));
                } else {
                    self.callbacks.push(Event::SolicitedConfirmReceived(ecsn));
                    self.confirmed(reported);
                    self.clear_written();
                    self.wait = if fin {
                        Wait::Idle
                    } else {
                        self.solicited_fragment(false, next_seq(ecsn))
                    };
                    self.run_idle();
                }
            }
            Wait::Unsolicited {
                seq: expected,
                null,
                reported,
                solicited,
                ..
            } => {
                if uns && seq == expected {
                    self.callbacks.push(Event::UnsolicitedConfirmReceived(seq));
                    self.confirmed(reported);
                    if null {
                        self.unsolicited = UnsolicitedState::Ready;
                    } else {
                        // the state the response left: leftovers keep the batch's deadline
                        self.clear_written();
                    }
                    self.end_unsolicited_wait();
                } else if uns {
                    self.callbacks.push(Event::UnexpectedConfirm(uns, seq));
                } else {
                    // Table 6-1 rows 20, 21 and 30: only the confirm awaited, before its timeout,
                    // without a callback. Once it's late it's no longer awaited
                    let now = self.now;
                    let awaited = solicited.filter(|awaited| now < awaited.deadline);
                    match awaited.filter(|awaited| awaited.ecsn == seq) {
                        Some(awaited) => self.confirmed(awaited.reported),
                        None => self.callbacks.push(Event::UnexpectedConfirm(uns, seq)),
                    }
                    if let Wait::Unsolicited { solicited, .. } = &mut self.wait {
                        *solicited = awaited.filter(|awaited| awaited.ecsn != seq);
                    }
                }
            }
        }
    }

    /// End the unsolicited confirm wait, and the wait for a solicited confirm in it, answering a
    /// READ received during it before anything else
    fn end_unsolicited_wait(&mut self) {
        self.wait = Wait::Idle;
        if let Some((seq, headers)) = self.deferred.take() {
            let wait = self.read(seq, &headers);
            self.enter(wait);
            self.last_valid = Some(Request {
                seq,
                function: Function::Read(headers),
            });
        }
        self.run_idle();
    }

    /// What the outstation does in idle: send the null unsolicited response until it's confirmed,
    /// then, after any retry delay, a response with the events of the enabled classes
    fn run_idle(&mut self) {
        if !matches!(self.wait, Wait::Idle) || !self.setup.unsolicited {
            return;
        }
        match self.unsolicited {
            UnsolicitedState::NullRequired => {
                let seq = self.take_unsolicited_seq();
                let ([iin1, iin2], reported) = self.response_iin(0);
                let response = vec![0xF0 | seq, 0x82, iin1, iin2];
                self.expect_write(&response, "null unsolicited response");
                self.enter_unsolicited_wait(seq, true, Some(0), response, reported);
            }
            UnsolicitedState::RetryDelay(at) => {
                if self.now < at {
                    return;
                }
                // the series after a failed one isn't held
                self.unsolicited = UnsolicitedState::Ready;
                self.send_events();
            }
            UnsolicitedState::Ready if self.setup.hold_ms.is_none() => self.send_events(),
            UnsolicitedState::Ready => {
                self.observe();
                let Some(window) = self.held_window() else {
                    return;
                };
                let count_reached = self
                    .setup
                    .count
                    .is_some_and(|count| self.held().count() >= usize::from(count));
                let must = self.now >= window.latest || count_reached;
                // before then, the model accepts a series it can't predict only when the
                // outstation sent one now
                let may = self.now >= window.earliest && self.unsolicited_sent_now();
                if must || may {
                    self.send_events();
                }
            }
        }
    }

    /// Send a series with the events of the enabled classes, if there are any. With a hold, the
    /// events it leaves over are due at once, so they go right after its confirm
    fn send_events(&mut self) {
        if !self.classes.contains(&true) {
            return;
        }
        // each series starts its selection from a reset
        self.reset();
        let classes = self.classes;
        let mut selected = false;
        for event in &mut self.events {
            if classes[usize::from(event.class)] {
                event.state = EventState::Selected;
                selected = true;
            }
        }
        if !selected {
            return;
        }
        let (bytes, _, _) =
            self.event_response(self.setup.unsolicited_size, "unsolicited response");
        let now = self.now;
        for event in &mut self.events {
            if event.state == EventState::Selected {
                event.due = Some(Due {
                    earliest: now,
                    latest: now,
                });
            }
        }
        let seq = self.take_unsolicited_seq();
        let ([iin1, iin2], reported) = self.response_iin(0);
        assert_eq!(
            bytes[..4],
            [0xF0 | seq, 0x82, iin1, iin2],
            "{}: unsolicited response header: {bytes:02X?}",
            self.context
        );
        self.enter_unsolicited_wait(seq, false, self.setup.max_retries, bytes, reported);
    }

    /// whether the next response the outstation sent is an unsolicited one, sent now
    fn unsolicited_sent_now(&self) -> bool {
        self.writes
            .front()
            .is_some_and(|(at, bytes)| *at == self.now && is_unsolicited(bytes))
    }

    /// whether a READ of several fragments has selected `event` and not yet sent it
    fn taken_by_read(&self, event: &Buffered) -> bool {
        matches!(self.wait, Wait::Solicited { fin: false, .. })
            && event.state == EventState::Selected
    }

    /// whether, with a hold, `event` waits to be reported unsolicited: in an enabled class, once
    /// the null response is confirmed and outside a retry delay, and neither carried by a
    /// response awaiting its confirm nor taken by a READ
    fn waits_for_report(&self, event: &Buffered) -> bool {
        self.setup.unsolicited
            && self.setup.hold_ms.is_some()
            && self.unsolicited == UnsolicitedState::Ready
            && self.classes[usize::from(event.class)]
            && event.state != EventState::Written
            && !self.taken_by_read(event)
    }

    /// when the held events may and must be reported
    fn held(&self) -> impl Iterator<Item = Due> + '_ {
        self.events
            .iter()
            .filter(|event| self.waits_for_report(event))
            .filter_map(|event| event.due)
    }

    /// when a series of the held events may and must start: the earliest of their windows
    fn held_window(&self) -> Option<Due> {
        self.held().reduce(|a, b| Due {
            earliest: a.earliest.min(b.earliest),
            latest: a.latest.min(b.latest),
        })
    }

    /// The outstation looks at its events, as it does after every input and at every deadline.
    /// An event that has started to wait for a report since joins the events already waiting,
    /// and goes with them; the first starts a hold, so it must go one hold later. An event that
    /// stops waiting (reported, read, or in a class no longer enabled) forgets when it was due.
    ///
    /// The outstation only notices that no events wait when it looks, and it counts the events a
    /// READ of several fragments is still taking. So when the first new events start to wait
    /// while such a READ takes events, or while the events waiting when it last looked are gone
    /// (an input both took them and queued, returned or enabled others, or an event evicted
    /// them), it may keep the hold of the events before them, and send up to one hold early:
    /// the model then accepts them any time from when they started to wait
    fn observe(&mut self) {
        let Some(hold_ms) = self.setup.hold_ms else {
            return;
        };
        let read_taking = self.events.iter().any(|event| self.taken_by_read(event));
        let early = read_taking || self.looked_busy;
        for position in 0..self.events.len() {
            let event = self.events[position];
            if !self.waits_for_report(&event) {
                self.events[position].due = None;
                continue;
            }
            if event.due.is_some() {
                continue;
            }
            let due = match self.held_window() {
                Some(window) => window,
                None => {
                    let latest = self.now + hold_ms;
                    Due {
                        earliest: if early { self.now } else { latest },
                        latest,
                    }
                }
            };
            self.events[position].due = Some(due);
        }
        self.looked_busy = read_taking || self.held().next().is_some();
    }

    fn take_unsolicited_seq(&mut self) -> u8 {
        let seq = self.next_unsolicited_seq;
        self.next_unsolicited_seq = next_seq(seq);
        seq
    }

    fn enter_unsolicited_wait(
        &mut self,
        seq: u8,
        null: bool,
        retries: Option<usize>,
        response: Vec<u8>,
        reported: Option<u64>,
    ) {
        self.callbacks.push(Event::EnterUnsolicitedConfirmWait(seq));
        self.last_unsolicited = Some(response);
        self.wait = Wait::Unsolicited {
            seq,
            null,
            retries,
            deadline: self.now + self.setup.confirm_ms,
            disabled: false,
            reported,
            solicited: None,
        };
    }

    /// Move the clock, firing each deadline on the way in order, and stopping where the
    /// outstation sent a series of held events early, if it may have
    fn advance(&mut self, ms: u64) {
        let target = self.now + ms;
        while let Some(at) = self.next_visit().filter(|at| *at <= target) {
            self.now = at;
            self.timeout();
            self.observe();
        }
        self.now = target;
    }

    /// The next deadline, or before it, the time of the next unsolicited response the outstation
    /// sent while idle, if a held event may go before its latest. `run_idle` decides whether the
    /// response may go then
    fn next_visit(&self) -> Option<u64> {
        let deadline = self.next_deadline();
        let early = matches!(self.wait, Wait::Idle)
            && self.unsolicited == UnsolicitedState::Ready
            && self.held().any(|due| due.earliest < due.latest);
        let sent = self
            .writes
            .front()
            .filter(|(at, bytes)| early && *at > self.now && is_unsolicited(bytes))
            .map(|(at, _)| *at);
        match (deadline, sent) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    fn timeout(&mut self) {
        match self.wait {
            Wait::Idle => self.run_idle(),
            Wait::Solicited { ecsn, .. } => {
                self.callbacks.push(Event::SolicitedConfirmTimeout(ecsn));
                self.reset();
                self.wait = Wait::Idle;
                self.run_idle();
            }
            Wait::Unsolicited {
                seq,
                null,
                retries,
                disabled,
                ..
            } => {
                let (retry, retries) = match retries {
                    None => (true, None),
                    Some(0) => (false, Some(0)),
                    Some(left) => (true, Some(left - 1)),
                };
                // TB2015-002a rules 15 and 16: no retry after a DISABLE or with a READ waiting
                let retry = retry && !disabled && self.deferred.is_none();
                self.callbacks
                    .push(Event::UnsolicitedConfirmTimeout(seq, retry));
                if retry {
                    let Some(response) = self.last_unsolicited.clone() else {
                        panic!("{}: an unsolicited wait with no response", self.context)
                    };
                    self.expect_write(&response, "unsolicited retry");
                    // the same wait goes on, with its wait for a solicited confirm
                    let now = self.now;
                    if let Wait::Unsolicited {
                        retries: left,
                        deadline,
                        ..
                    } = &mut self.wait
                    {
                        *left = retries;
                        *deadline = now + self.setup.confirm_ms;
                    }
                } else {
                    self.reset();
                    self.unsolicited = if null {
                        UnsolicitedState::NullRequired
                    } else {
                        UnsolicitedState::RetryDelay(self.now + self.setup.retry_ms)
                    };
                    self.end_unsolicited_wait();
                }
            }
        }
    }

    /// A new connection forgets the last request, a deferred READ and the stored responses, and
    /// returns every event to the buffer. The unsolicited state, the enabled classes, the restart
    /// IIN and the broadcast IIN stay.
    fn reconnect(&mut self) {
        self.reset();
        self.last_valid = None;
        self.deferred = None;
        self.last_solicited = None;
        self.last_reported = None;
        self.last_unsolicited = None;
        self.wait = Wait::Idle;
        self.run_idle();
    }
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub(super) enum ConfirmChoice {
    /// the sequence number and UNS bit of the response awaited
    Expected,
    /// another sequence number
    Offset(u8),
    /// the other UNS bit
    OtherKind,
}

impl ConfirmChoice {
    fn seq(self, base: u8) -> u8 {
        match self {
            ConfirmChoice::Expected | ConfirmChoice::OtherKind => base,
            ConfirmChoice::Offset(offset) => (base + offset) % 16,
        }
    }
}

#[derive(Copy, Clone, Debug)]
pub(super) enum AdvanceChoice {
    /// to 1 ms before the next deadline
    BeforeDeadline,
    AtDeadline,
    AfterDeadline,
    Millis(u64),
}

impl AdvanceChoice {
    /// How far to advance with the next deadline `until` ms away, if any, or `fallback` ms if
    /// there's none
    pub(super) fn ms(self, until: Option<u64>, fallback: u64) -> u64 {
        match (self, until) {
            (AdvanceChoice::BeforeDeadline, Some(ms)) => ms - 1,
            (AdvanceChoice::AtDeadline, Some(ms)) => ms,
            (AdvanceChoice::AfterDeadline, Some(ms)) => ms + 1,
            (AdvanceChoice::Millis(ms), _) => ms,
            (_, None) => fallback,
        }
    }
}

#[derive(Clone, Debug)]
pub(super) enum Op {
    Update {
        kind: Kind,
        index: u16,
        count: u64,
    },
    /// a request with the next sequence number
    Request(Function),
    /// a request to a broadcast address, with the next sequence number
    Broadcast(BroadcastConfirmMode, Function),
    /// a request with the last request's sequence number
    SameSeq(Function),
    /// send the last request's bytes again
    Repeat,
    SolicitedConfirm(ConfirmChoice),
    UnsolicitedConfirm(ConfirmChoice),
    Advance(AdvanceChoice),
    Reconnect,
}

fn kind() -> impl Strategy<Value = Kind> {
    prop_oneof![Just(Kind::Counter), Just(Kind::Analog)]
}

pub(super) fn classes() -> impl Strategy<Value = [bool; 3]> {
    (1u8..8).prop_map(|mask| [mask & 1 != 0, mask & 2 != 0, mask & 4 != 0])
}

fn read_header() -> impl Strategy<Value = ReadHeader> {
    let limit = || prop_oneof![2 => Just(None), 1 => (1u8..6).prop_map(Some)];
    prop_oneof![
        3 => (0u8..3, limit()).prop_map(|(class, limit)| ReadHeader::Class(class, limit)),
        1 => (kind(), limit()).prop_map(|(kind, limit)| ReadHeader::Type(kind, limit)),
    ]
}

pub(super) fn confirm_choice() -> impl Strategy<Value = ConfirmChoice> {
    prop_oneof![
        6 => Just(ConfirmChoice::Expected),
        1 => (1u8..16).prop_map(ConfirmChoice::Offset),
        1 => Just(ConfirmChoice::OtherKind),
    ]
}

pub(super) fn advance_choice() -> impl Strategy<Value = AdvanceChoice> {
    prop_oneof![
        2 => Just(AdvanceChoice::BeforeDeadline),
        2 => Just(AdvanceChoice::AtDeadline),
        2 => Just(AdvanceChoice::AfterDeadline),
        1 => Just(AdvanceChoice::Millis(1)),
        1 => (0u64..5000).prop_map(AdvanceChoice::Millis),
    ]
}

pub(super) fn update_op() -> impl Strategy<Value = Op> {
    // a few events, or enough to fill more than one response of the minimum size
    let count = prop_oneof![3 => 1u64..5, 1 => LARGE_UPDATE];
    (kind(), 0..POINTS, count).prop_map(|(kind, index, count)| Op::Update { kind, index, count })
}

/// enough events to fill more than one response of the minimum size
const LARGE_UPDATE: Range<u64> = 30..46;

fn large_update_op() -> impl Strategy<Value = Op> {
    (kind(), 0..POINTS, LARGE_UPDATE).prop_map(|(kind, index, count)| Op::Update {
        kind,
        index,
        count,
    })
}

pub(super) fn read_every_class() -> Function {
    Function::Read((0..3).map(|class| ReadHeader::Class(class, None)).collect())
}

pub(super) fn read_function() -> impl Strategy<Value = Function> {
    prop::collection::vec(read_header(), 1..4).prop_map(Function::Read)
}

/// a request's function, a READ `reads` times and an ENABLE_UNSOLICITED `enables` times as likely as
/// each of the others
pub(super) fn function(reads: u32, enables: u32) -> impl Strategy<Value = Function> {
    prop_oneof![
        reads => read_function(),
        enables => classes().prop_map(Function::EnableUnsolicited),
        1 => classes().prop_map(Function::DisableUnsolicited),
        1 => Just(Function::DelayMeasure),
        1 => Just(Function::ClearRestart),
    ]
}

pub(super) fn broadcast_mode() -> impl Strategy<Value = BroadcastConfirmMode> {
    prop_oneof![
        1 => Just(BroadcastConfirmMode::NotRequired),
        1 => Just(BroadcastConfirmMode::Optional),
        2 => Just(BroadcastConfirmMode::Mandatory),
    ]
}

fn broadcast_op() -> impl Strategy<Value = Op> {
    (broadcast_mode(), function(1, 1)).prop_map(|(mode, function)| Op::Broadcast(mode, function))
}

fn read_op() -> impl Strategy<Value = Op> {
    read_function().prop_map(Op::Request)
}

/// a new request, one with the last request's sequence number, or a repeat, each function as
/// likely as the others
fn request_op() -> impl Strategy<Value = Op> {
    prop_oneof![
        3 => function(1, 1).prop_map(Op::Request),
        2 => function(1, 1).prop_map(Op::SameSeq),
        1 => Just(Op::Repeat),
    ]
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        6 => update_op(),
        10 => function(5, 2).prop_map(Op::Request),
        2 => function(5, 2).prop_map(Op::SameSeq),
        4 => confirm_choice().prop_map(Op::SolicitedConfirm),
        4 => confirm_choice().prop_map(Op::UnsolicitedConfirm),
        2 => Just(Op::Repeat),
        1 => broadcast_op(),
        4 => advance_choice().prop_map(Op::Advance),
        2 => Just(Op::Reconnect),
    ]
}

/// A READ, an update and any request. When the READ enters the solicited confirm wait and the
/// update is in a class enabled for unsolicited responses, the request is new while an unsolicited
/// response is due (Table 6-1 rows 15 and 18), or a repeat.
fn request_after_read_and_update() -> impl Strategy<Value = Vec<Op>> {
    (read_op(), update_op(), request_op()).prop_map(|(read, update, next)| vec![read, update, next])
}

/// The confirm of the null unsolicited response, unsolicited responses enabled for every class but
/// one, events in that class and a READ of them, which enters the solicited confirm wait, then an
/// event in an enabled class, due as an unsolicited response, and either any request or a READ and
/// the confirm of its response (Table 6-1 row 15). That READ names the third class, which holds no
/// events unless earlier inputs left some, or some of the three: the first READ's, the due event's
/// and the third. When it carries no events, its response asks for no confirm and the due response
/// follows at once; otherwise the due response waits for the confirm
fn due_in_the_solicited_wait() -> impl Strategy<Value = Vec<Op>> {
    (kind(), 0..POINTS, 1u64..5, kind(), 0..POINTS).prop_flat_map(
        |(kind, index, count, due_kind, due_index)| {
            let class = kind.class(index);
            // the first point from `due_index` on in another class
            let due_index = (0..POINTS)
                .map(|offset| (due_index + offset) % POINTS)
                .find(|index| due_kind.class(*index) != class)
                .unwrap_or(due_index);
            let due_class = due_kind.class(due_index);
            let third = (0..3)
                .find(|c| *c != class && *c != due_class)
                .unwrap_or(class);
            let named = prop_oneof![Just([false, false, true]), classes()];
            let read = named.prop_map(move |named| {
                let headers = [class, due_class, third]
                    .into_iter()
                    .zip(named)
                    .filter(|(_, named)| *named)
                    .map(|(class, _)| ReadHeader::Class(class, None))
                    .collect();
                vec![
                    Op::Request(Function::Read(headers)),
                    Op::SolicitedConfirm(ConfirmChoice::Expected),
                ]
            });
            let next = prop_oneof![
                6 => request_op().prop_map(|request| vec![request]),
                2 => read,
                1 => broadcast_op().prop_map(|broadcast| vec![broadcast]),
            ];
            next.prop_map(move |next| {
                let mut ops = vec![
                    Op::UnsolicitedConfirm(ConfirmChoice::Expected),
                    Op::Request(Function::EnableUnsolicited([0, 1, 2].map(|c| c != class))),
                    Op::Update { kind, index, count },
                    Op::Request(Function::Read(vec![ReadHeader::Class(class, None)])),
                    Op::Update {
                        kind: due_kind,
                        index: due_index,
                        count: 1,
                    },
                ];
                ops.extend(next);
                ops
            })
        },
    )
}

/// An update and any request, in either order, perhaps a solicited confirm or a wait to the next
/// deadline, and a repeat of the request. The request or its repeat often arrives in the null
/// unsolicited response's confirm wait, or in the wait of an unsolicited response that the update
/// started. There the repeat of a request other than a READ gets the stored response, and a READ
/// waits for the end of the wait. A READ held in the null response's wait is answered at its
/// timeout, and its repeat may arrive in the next null response's wait. A confirm before the
/// repeat, which in idle confirms nothing, doesn't change what the repeat matches
fn repeat_in_the_unsolicited_wait() -> impl Strategy<Value = Vec<Op>> {
    let between = prop::option::of(prop_oneof![
        confirm_choice().prop_map(Op::SolicitedConfirm),
        Just(Op::Advance(AdvanceChoice::AtDeadline)),
    ]);
    (update_op(), function(2, 1), any::<bool>(), between).prop_map(
        |(update, function, update_first, between)| {
            let mut ops = vec![update, Op::Request(function)];
            if !update_first {
                ops.reverse();
            }
            ops.extend(between);
            ops.push(Op::Repeat);
            ops
        },
    )
}

/// Large updates, a READ, the confirm of its first fragment and a repeat of the READ: a repeat of a
/// later fragment of the series, and of a middle one when there are three or more
fn repeat_of_a_later_fragment() -> impl Strategy<Value = Vec<Op>> {
    let read = prop_oneof![read_op(), Just(Op::Request(read_every_class()))];
    (prop::collection::vec(large_update_op(), 2..5), read).prop_map(|(mut ops, read)| {
        ops.extend([
            read,
            Op::SolicitedConfirm(ConfirmChoice::Expected),
            Op::Repeat,
        ]);
        ops
    })
}

/// A READ, a wait shorter than the confirm timeout, a repeat of the READ, then waits to 1 ms before
/// the next deadline and to it. When the repeat restarts the READ's solicited confirm wait after
/// some time has passed, the first of those waits reaches or passes the deadline the READ set,
/// where a wait that wasn't restarted would end, and the second ends the wait at the deadline the
/// repeat set
fn timeout_of_a_restarted_wait() -> impl Strategy<Value = Vec<Op>> {
    let advance = prop_oneof![
        Just(AdvanceChoice::BeforeDeadline),
        Just(AdvanceChoice::Millis(1))
    ];
    (read_op(), advance).prop_map(|(read, advance)| {
        vec![
            read,
            Op::Advance(advance),
            Op::Repeat,
            Op::Advance(AdvanceChoice::BeforeDeadline),
            Op::Advance(AdvanceChoice::AtDeadline),
        ]
    })
}

/// An update, a DISABLE_UNSOLICITED, perhaps to a broadcast address, and waits to the next two
/// deadlines: the timeout of an unsolicited confirm wait after a DISABLE, and the next series after
/// the retry delay. After the null response's wait, the next null response reports a broadcast
fn timeout_after_disable() -> impl Strategy<Value = Vec<Op>> {
    let disable = (prop::option::of(broadcast_mode()), classes()).prop_map(|(mode, classes)| {
        let disable = Function::DisableUnsolicited(classes);
        match mode {
            Some(mode) => Op::Broadcast(mode, disable),
            None => Op::Request(disable),
        }
    });
    (update_op(), disable).prop_map(|(update, disable)| {
        vec![
            update,
            disable,
            Op::Advance(AdvanceChoice::AtDeadline),
            Op::Advance(AdvanceChoice::AtDeadline),
        ]
    })
}

/// Events, perhaps a READ of them, a broadcast and any request in either order, perhaps another
/// input, and a solicited confirm. The broadcast often arrives in the READ's solicited confirm wait
/// or in an unsolicited confirm wait, where a response other than a READ's asks for a confirm to
/// report a mandatory broadcast. The input between is a wait to the next deadline, which ends the
/// solicited confirm wait, or retries the unsolicited response and makes the solicited confirm
/// late; a repeat, which asks for the confirm again or, after the broadcast, is the response
/// without IIN1.0; another request; or the unsolicited confirm, after which the solicited confirm
/// isn't awaited
fn broadcast_and_a_request() -> impl Strategy<Value = Vec<Op>> {
    let start = prop_oneof![
        update_op().prop_map(|update| vec![update]),
        (update_op(), read_op()).prop_map(|(update, read)| vec![update, read]),
    ];
    let between = prop::option::weighted(
        0.75,
        prop_oneof![
            2 => Just(Op::Advance(AdvanceChoice::AtDeadline)),
            1 => Just(Op::Repeat),
            1 => request_op(),
            1 => Just(Op::UnsolicitedConfirm(ConfirmChoice::Expected)),
        ],
    );
    (
        start,
        broadcast_op(),
        function(1, 1),
        any::<bool>(),
        between,
        confirm_choice(),
    )
        .prop_map(
            |(mut ops, broadcast, function, broadcast_first, between, confirm)| {
                let mut pair = [broadcast, Op::Request(function)];
                if !broadcast_first {
                    pair.reverse();
                }
                ops.extend(pair);
                ops.extend(between);
                ops.push(Op::SolicitedConfirm(confirm));
                ops
            },
        )
}

/// Single ops, and runs of ops that reach states single ops rarely do
fn ops() -> impl Strategy<Value = Vec<Op>> {
    let run = prop_oneof![
        16 => op().prop_map(|op| vec![op]),
        2 => request_after_read_and_update(),
        7 => due_in_the_solicited_wait(),
        1 => repeat_of_a_later_fragment(),
        1 => timeout_of_a_restarted_wait(),
        1 => timeout_after_disable(),
        4 => repeat_in_the_unsolicited_wait(),
        2 => broadcast_and_a_request(),
    ];
    prop::collection::vec(run, 1..40).prop_map(|runs| runs.concat())
}

/// No hold in half the cases, which is the default. Otherwise a hold, a period that's never
/// shorter than 1 ms, as short as a step or longer than the confirm timeout, with a count in half
/// of them: one event, a few, or more than one response of the minimum size carries
fn hold() -> impl Strategy<Value = (Option<u64>, Option<u16>)> {
    let count = prop_oneof![
        2 => Just(None),
        1 => Just(Some(1u16)),
        1 => (2u16..8).prop_map(Some),
        1 => (60u16..120).prop_map(Some),
    ];
    let hold_ms = prop_oneof![1 => 1u64..10, 3 => 10u64..5000];
    prop_oneof![
        1 => Just((None, None)),
        1 => (hold_ms, count).prop_map(|(hold_ms, count)| (Some(hold_ms), count)),
    ]
}

pub(super) fn setup() -> impl Strategy<Value = Setup> {
    // small limits evict often, middle ones evict during a series of several fragments, and 0
    // takes no events. Each class's limit is 0 in one case in ten, so about three cases in four have
    // room in all three classes
    let limit = || {
        prop_oneof![
            1 => Just(0u16),
            3 => 1u16..5,
            3 => 35u16..60,
            3 => Just(100u16),
        ]
    };
    let size = || prop_oneof![Just(<BufferSize>::MIN), Just(2048)];
    (
        prop::bool::weighted(0.75),
        prop::bool::weighted(0.9),
        prop_oneof![Just(None), (0usize..3).prop_map(Some)],
        prop_oneof![Just(1u64), 2u64..3000],
        // a retry delay is a period, which is never shorter than 1 ms
        1u64..3000,
        hold(),
        [limit(), limit(), limit()],
        size(),
        size(),
    )
        .prop_map(
            |(
                unsolicited,
                broadcast,
                max_retries,
                confirm_ms,
                retry_ms,
                (hold_ms, count),
                max_events,
                solicited_size,
                unsolicited_size,
            )| Setup {
                unsolicited,
                broadcast,
                max_retries,
                confirm_ms,
                // distinct from the confirm timeout, so that the two can't be confused
                retry_ms: if retry_ms == confirm_ms {
                    retry_ms + 1
                } else {
                    retry_ms
                },
                hold_ms,
                count,
                max_events,
                solicited_size,
                unsolicited_size,
            },
        )
}

pub(super) fn config(setup: Setup) -> ChannelOfOne {
    let mut config = get_default_unsolicited_config();
    config.support_unsolicited = setup.unsolicited;
    config.session.process_broadcast = setup.broadcast;
    config.session.confirm_timeout = Period::from_millis(setup.confirm_ms);
    config.session.unsolicited_retry_delay = Period::from_millis(setup.retry_ms);
    config.session.max_unsolicited_retries = setup.max_retries;
    config.session.unsolicited_hold = setup
        .hold_ms
        .map(|hold_ms| unsolicited_hold(Duration::from_millis(hold_ms), setup.count));
    config.session.solicited_buffer_size = BufferSize::saturating(setup.solicited_size);
    config.unsolicited_buffer_size = BufferSize::saturating(setup.unsolicited_size);
    without_keep_alive(config)
}

pub(super) fn database(setup: Setup) -> DatabaseConfig {
    let [max_class_1, max_class_2, max_class_3] = setup.max_events;
    let events = EventBufferConfig::no_events()
        .max_class_1(max_class_1)
        .max_class_2(max_class_2)
        .max_class_3(max_class_3);
    DatabaseConfig::new(events)
}

pub(super) fn add_points(db: &mut Database) {
    for index in 0..POINTS {
        db.add(
            index,
            Some(event_class(Kind::Counter.class(index))),
            CounterConfig::default(),
        );
        db.add(
            index,
            Some(event_class(Kind::Analog.class(index))),
            AnalogInputConfig::default(),
        );
    }
}

/// update the point once for each of `ids`
pub(super) fn update_each(
    db: &mut Database,
    kind: Kind,
    index: u16,
    ids: Range<u64>,
) -> Vec<UpdateInfo> {
    ids.map(|id| update(db, kind, index, id)).collect()
}

/// update the point to `id + 1`, the value of the event `id` if the update creates one
fn update(db: &mut Database, kind: Kind, index: u16, id: u64) -> UpdateInfo {
    let value = u32::try_from(id + 1).unwrap();
    let time = Time::synchronized(0);
    let options = UpdateOptions::detect_event();
    match kind {
        Kind::Counter => db.update(index, &Counter::new(value, Flags::ONLINE, time), options),
        Kind::Analog => db.update(
            index,
            &AnalogInput::new(f64::from(value), Flags::ONLINE, time),
            options,
        ),
    }
}

/// Give the input to the outstation, and check what it did against the model
fn step(harness: &mut CoreHarness, model: &mut Model, input: Input) {
    let mut updates = Vec::new();
    match &input {
        // the harness started the outstation
        Input::Start => {}
        Input::Update { kind, index, ids } => {
            updates = harness.transaction(|db| update_each(db, *kind, *index, ids.clone()));
        }
        Input::Request(request) => harness.send_and_process(&request.bytes()),
        Input::Broadcast(mode, request) => harness.send_broadcast(*mode, &request.bytes()),
        Input::Confirm { uns: false, seq } => harness.send_and_process(&confirm(*seq)),
        Input::Confirm { uns: true, seq } => harness.send_and_process(&unsolicited_confirm(*seq)),
        Input::Advance(ms) => harness.advance(Duration::from_millis(*ms)),
        // the caller began the next session
        Input::Reconnect => {}
    }

    // every response and callback since the last input: the model accepts no more than it expects
    let writes = harness
        .drain_timed_responses()
        .into_iter()
        .map(|(at, bytes)| (u64::try_from(at.as_millis()).unwrap(), bytes))
        .collect();
    let callbacks = harness.drain_events();

    let outcome = model.apply(&input, writes);
    assert_eq!(callbacks, outcome.callbacks, "{}: callbacks", model.context);
    assert_eq!(updates, outcome.updates, "{}: updates", model.context);
    assert_eq!(
        harness.elapsed(),
        Duration::from_millis(model.now),
        "{}: clock",
        model.context
    );
}

fn check_model(setup: Setup, ops: Vec<Op>) {
    let mut outstation = TestOutstation::with_database(config(setup), database(setup));
    let mut harness = outstation.begin();
    harness.transaction(add_points);
    let mut model = Model::new(setup);

    step(&mut harness, &mut model, Input::Start);
    for op in &ops {
        if let Some(input) = model.resolve(op) {
            if matches!(input, Input::Reconnect) {
                // the connection is lost, and the next begins another session
                drop(harness);
                harness = outstation.begin();
            }
            step(&mut harness, &mut model, input);
        }
    }

    // Every event left is reported and confirmed exactly once
    let limit = model.drain_limit();
    for _ in 0..limit {
        let Some(op) = model.drain_op() else {
            break;
        };
        let input = model.resolve(&op).expect("the drain's inputs always apply");
        step(&mut harness, &mut model, input);
    }
    assert!(
        model.drain_op().is_none(),
        "the buffer still holds {} events after {limit} inputs of the drain",
        model.events.len()
    );
    // and the harness checks that the outstation has nothing more to say when it drops
}

proptest! {
    #![proptest_config(crate::util::test_support::proptest_config(128))]

    #[test]
    fn session_follows_the_event_and_confirm_model(
        setup in setup(),
        ops in ops(),
    ) {
        check_model(setup, ops);
    }
}

/// A case with unsolicited responses enabled and no retries, whose ops end in the solicited confirm
/// wait of a READ while an unsolicited response is due, then send `request`
fn due_in_the_solicited_wait_case(request: Op) -> (Setup, Vec<Op>) {
    let setup = Setup {
        confirm_ms: 2047,
        retry_ms: 2,
        max_events: [1, 1, 1],
        ..unsolicited_with_retries(Some(0))
    };
    let ops = vec![
        // the null unsolicited response
        Op::UnsolicitedConfirm(ConfirmChoice::Expected),
        Op::Request(Function::EnableUnsolicited([false, false, true])),
        // a class 3 event, sent unsolicited
        Op::Update {
            kind: Kind::Counter,
            index: 2,
            count: 1,
        },
        // no retries: the retry delay starts
        Op::Advance(AdvanceChoice::AtDeadline),
        // answered with CON, entering the solicited confirm wait
        Op::Request(Function::Read(vec![ReadHeader::Class(2, None)])),
        // past the retry delay, so an unsolicited response is due
        Op::Advance(AdvanceChoice::BeforeDeadline),
        request,
    ];
    (setup, ops)
}

/// The property's first failure: a new READ in the solicited confirm wait, after the unsolicited
/// retry delay has passed, is answered before the unsolicited response that's due (Table 6-1 row
/// 15)
#[test]
fn new_read_in_the_solicited_wait_comes_before_a_due_unsolicited_response() {
    let (setup, ops) =
        due_in_the_solicited_wait_case(Op::Request(Function::Read(vec![ReadHeader::Class(
            0, None,
        )])));
    check_model(setup, ops);
}

/// Like a READ, a new request of another function in the solicited confirm wait is answered
/// before the unsolicited response that's due (Table 6-1 row 15)
#[test]
fn new_non_read_in_the_solicited_wait_comes_before_a_due_unsolicited_response() {
    let (setup, ops) = due_in_the_solicited_wait_case(Op::Request(Function::DelayMeasure));
    check_model(setup, ops);
}

/// a case without unsolicited responses, with room for 100 class 1 events
pub(super) fn solicited_only() -> Setup {
    Setup {
        unsolicited: false,
        broadcast: true,
        max_retries: None,
        confirm_ms: 1000,
        retry_ms: 5000,
        hold_ms: None,
        count: None,
        max_events: [100, 1, 1],
        solicited_size: <BufferSize>::MIN,
        unsolicited_size: <BufferSize>::MIN,
    }
}

/// class 1 events, from counter 0
pub(super) fn class_1_events(count: u64) -> Op {
    Op::Update {
        kind: Kind::Counter,
        index: 0,
        count,
    }
}

/// a READ of the class 1 events
pub(super) fn class_1_read() -> Op {
    Op::Request(Function::Read(vec![ReadHeader::Class(0, None)]))
}

/// A request in the solicited confirm wait with the READ's sequence number but other headers is a
/// new request, not a repeat (Table 6-1 row 18): it ends the wait and is answered
#[test]
fn request_with_the_reads_sequence_number_and_other_headers_is_new() {
    let ops = vec![
        class_1_events(3),
        Op::Request(Function::Read(vec![ReadHeader::Class(0, None)])),
        // one event, in a new wait for the same sequence number
        Op::SameSeq(Function::Read(vec![ReadHeader::Class(0, Some(1))])),
        Op::SolicitedConfirm(ConfirmChoice::Expected),
        // and a request of another function
        class_1_events(1),
        Op::Request(Function::Read(vec![ReadHeader::Class(0, None)])),
        Op::SameSeq(Function::DelayMeasure),
    ];
    check_model(solicited_only(), ops);
}

/// A repeated READ while the first, a middle or the last fragment of its series waits for its
/// confirm gets that fragment's bytes again, as often as it's repeated, and the series goes on from
/// there
#[test]
fn repeated_read_gets_the_fragment_waiting() {
    let ops = vec![
        // three fragments, the first two of the minimum size and the last shorter
        class_1_events(80),
        class_1_read(),
        Op::Repeat,
        Op::SolicitedConfirm(ConfirmChoice::Expected),
        Op::Repeat,
        Op::Repeat,
        Op::SolicitedConfirm(ConfirmChoice::Expected),
        Op::Repeat,
        Op::SolicitedConfirm(ConfirmChoice::Expected),
    ];
    check_model(solicited_only(), ops);
}

/// A repeated READ in the solicited confirm wait restarts the confirm timeout: the wait doesn't end
/// at the first deadline, but at the one the repeat set
#[test]
fn repeated_read_restarts_the_solicited_confirm_timeout() {
    let ops = vec![
        class_1_events(1),
        Op::Request(Function::Read(vec![ReadHeader::Class(0, None)])),
        Op::Advance(AdvanceChoice::Millis(400)),
        Op::Repeat,
        // past the first deadline
        Op::Advance(AdvanceChoice::Millis(800)),
        Op::Advance(AdvanceChoice::BeforeDeadline),
        Op::Advance(AdvanceChoice::AtDeadline),
    ];
    check_model(solicited_only(), ops);
}

/// A case with unsolicited responses and room for 100 class 1 events. The confirm timeout, the
/// retry delay and the 5 s select timeout all differ, so that none can stand in for another
pub(super) fn unsolicited_with_retries(max_retries: Option<usize>) -> Setup {
    Setup {
        unsolicited: true,
        broadcast: true,
        max_retries,
        confirm_ms: 2000,
        retry_ms: 11000,
        hold_ms: None,
        count: None,
        max_events: [100, 1, 1],
        solicited_size: <BufferSize>::MIN,
        unsolicited_size: <BufferSize>::MIN,
    }
}

/// longer than the confirm timeout and the retry delay together
const SILENCE: AdvanceChoice = AdvanceChoice::Millis(30_000);

/// to 1 ms before the next deadline, and then to it
fn to_the_deadline() -> Vec<Op> {
    vec![
        Op::Advance(AdvanceChoice::BeforeDeadline),
        Op::Advance(AdvanceChoice::AtDeadline),
    ]
}

/// The confirm of the null unsolicited response, unsolicited responses enabled for every class, and
/// a class 1 event, sent in an unsolicited response that waits for its confirm
fn unsolicited_class_1_event() -> Vec<Op> {
    vec![
        Op::UnsolicitedConfirm(ConfirmChoice::Expected),
        Op::Request(Function::EnableUnsolicited([true; 3])),
        class_1_events(1),
    ]
}

fn disable_unsolicited(classes: [bool; 3]) -> Op {
    Op::Request(Function::DisableUnsolicited(classes))
}

/// The null unsolicited response isn't retried but sent again with the next sequence number each
/// time its confirm wait times out, whatever the retry limit
#[test]
fn null_unsolicited_response_is_sent_again_with_the_next_sequence_number() {
    for max_retries in [None, Some(2)] {
        let ops = [to_the_deadline(), to_the_deadline()].concat();
        check_model(unsolicited_with_retries(max_retries), ops);
    }
}

/// With no retry limit, an unsolicited response is sent again byte for byte each time its confirm
/// wait times out, until the master confirms it
#[test]
fn unsolicited_response_is_sent_again_until_it_is_confirmed() {
    let ops = [
        unsolicited_class_1_event(),
        to_the_deadline(),
        to_the_deadline(),
        to_the_deadline(),
        vec![Op::UnsolicitedConfirm(ConfirmChoice::Expected)],
    ]
    .concat();
    check_model(unsolicited_with_retries(None), ops);
}

/// After its last retry, an unsolicited series ends at the confirm timeout, and the next series
/// starts with the next sequence number once the retry delay has passed
#[test]
fn next_unsolicited_series_starts_after_the_last_retry_and_the_retry_delay() {
    for retries in 0..3 {
        let mut ops = unsolicited_class_1_event();
        // each retry, the end of the series and the end of the retry delay
        for _ in 0..retries + 2 {
            ops.extend(to_the_deadline());
        }
        ops.push(Op::UnsolicitedConfirm(ConfirmChoice::Expected));
        check_model(unsolicited_with_retries(Some(retries)), ops);
    }
}

/// In the retry delay that follows an unconfirmed unsolicited response, that response's event is
/// reported in IIN again, and a READ reports it with the one since, and its confirm deletes both
#[test]
fn read_in_the_retry_delay_reports_the_events_of_the_unconfirmed_unsolicited_response() {
    let ops = [
        unsolicited_class_1_event(),
        // no retries: the retry delay starts
        to_the_deadline(),
        vec![
            Op::Request(Function::DelayMeasure),
            class_1_events(1),
            class_1_read(),
            Op::SolicitedConfirm(ConfirmChoice::Expected),
            class_1_read(),
        ],
    ]
    .concat();
    check_model(unsolicited_with_retries(Some(0)), ops);
}

/// A DISABLE_UNSOLICITED in the confirm wait of the null unsolicited response, or of one with an
/// event, doesn't end the wait: the confirm that follows does, deleting the event, and nothing is
/// sent after it
#[test]
fn confirm_after_disable_unsolicited_ends_the_unsolicited_confirm_wait() {
    for wait in [Vec::new(), unsolicited_class_1_event()] {
        let ops = [
            wait,
            vec![
                disable_unsolicited([true; 3]),
                Op::UnsolicitedConfirm(ConfirmChoice::Expected),
                Op::Advance(SILENCE),
                class_1_read(),
            ],
        ]
        .concat();
        check_model(unsolicited_with_retries(None), ops);
    }
}

/// After a DISABLE_UNSOLICITED, the confirm wait of the null unsolicited response times out and the
/// null response is sent again with the next sequence number. One with an event times out without
/// a retry, despite no retry limit, and no other series starts: the event is left for a READ
#[test]
fn timeout_after_disable_unsolicited_ends_the_unsolicited_confirm_wait_without_a_retry() {
    let null = [vec![disable_unsolicited([true; 3])], to_the_deadline()].concat();
    let data = [
        unsolicited_class_1_event(),
        vec![disable_unsolicited([true; 3])],
        to_the_deadline(),
        vec![Op::Advance(SILENCE), class_1_read()],
    ]
    .concat();
    for ops in [null, data] {
        check_model(unsolicited_with_retries(None), ops);
    }
}

/// A DISABLE_UNSOLICITED of another class than the unsolicited response's event ends its retries:
/// the wait times out without the retry left, and as the event's class is still enabled, the next
/// series starts after the retry delay
#[test]
fn disable_unsolicited_of_another_class_ends_the_unsolicited_retries() {
    let ops = [
        unsolicited_class_1_event(),
        // the first retry
        vec![
            Op::Advance(AdvanceChoice::AtDeadline),
            disable_unsolicited([false, true, false]),
        ],
        // the end of the series, and the next one
        to_the_deadline(),
        to_the_deadline(),
        vec![Op::UnsolicitedConfirm(ConfirmChoice::Expected)],
    ]
    .concat();
    check_model(unsolicited_with_retries(Some(2)), ops);
}

/// The solicited confirm wait ends at the confirm timeout, not before
#[test]
fn solicited_confirm_wait_ends_at_the_confirm_timeout() {
    let ops = [vec![class_1_events(1), class_1_read()], to_the_deadline()].concat();
    check_model(solicited_only(), ops);
}

/// In the solicited confirm wait, a confirm with another sequence number and one with the UNS bit
/// are reported and ignored, and the expected confirm still deletes the response's event
#[test]
fn wrong_confirms_in_the_solicited_confirm_wait_are_ignored() {
    let ops = vec![
        class_1_events(1),
        class_1_read(),
        Op::SolicitedConfirm(ConfirmChoice::Offset(1)),
        Op::SolicitedConfirm(ConfirmChoice::OtherKind),
        Op::SolicitedConfirm(ConfirmChoice::Expected),
        // whose IIN no longer reports it
        Op::Request(Function::DelayMeasure),
    ];
    check_model(solicited_only(), ops);
}

/// In the confirm wait of the null unsolicited response, and of one with an event, a confirm with
/// another sequence number and one without the UNS bit are ignored without a callback, and the
/// expected confirm still ends the wait
#[test]
fn wrong_confirms_in_the_unsolicited_confirm_wait_are_ignored() {
    let wrong = || {
        vec![
            Op::UnsolicitedConfirm(ConfirmChoice::Offset(1)),
            Op::UnsolicitedConfirm(ConfirmChoice::OtherKind),
        ]
    };
    let ops = [
        wrong(),
        unsolicited_class_1_event(),
        wrong(),
        vec![Op::UnsolicitedConfirm(ConfirmChoice::Expected)],
    ]
    .concat();
    check_model(unsolicited_with_retries(None), ops);
}

/// The unsolicited response that becomes due in the solicited confirm wait is sent once the wait
/// ends, by its confirm or at its timeout
#[test]
fn end_of_the_solicited_confirm_wait_releases_a_due_unsolicited_response() {
    // unsolicited responses for class 2 only, a READ of a class 1 event that waits for its confirm,
    // then a class 2 event
    let due = vec![
        Op::UnsolicitedConfirm(ConfirmChoice::Expected),
        Op::Request(Function::EnableUnsolicited([false, true, false])),
        class_1_events(1),
        class_1_read(),
        Op::Update {
            kind: Kind::Counter,
            index: 1,
            count: 1,
        },
    ];
    for end in [
        vec![Op::SolicitedConfirm(ConfirmChoice::Expected)],
        to_the_deadline(),
    ] {
        let ops = [due.clone(), end].concat();
        check_model(unsolicited_with_retries(None), ops);
    }
}

const BROADCAST_MODES: [BroadcastConfirmMode; 3] = [
    BroadcastConfirmMode::NotRequired,
    BroadcastConfirmMode::Optional,
    BroadcastConfirmMode::Mandatory,
];

/// a request that changes nothing, whose response shows the IIN
pub(super) fn probe() -> Op {
    Op::Request(Function::DelayMeasure)
}

/// A broadcast in the solicited confirm wait of a READ ends the wait, returning the READ's event to
/// the buffer, and gets no response. The next response reports it with IIN1.0, which ends with
/// that response, or, if the broadcast requires a confirm, with the confirm the response asks for
#[test]
fn broadcast_in_the_solicited_confirm_wait_is_reported_by_the_next_response() {
    for mode in BROADCAST_MODES {
        let ops = vec![
            class_1_events(1),
            class_1_read(),
            Op::Broadcast(mode, Function::ClearRestart),
            probe(),
            // ignored in idle unless the response asked for it
            Op::SolicitedConfirm(ConfirmChoice::Expected),
            probe(),
        ];
        check_model(solicited_only(), ops);
    }
}

/// A broadcast ENABLE_UNSOLICITED enables the classes, and the unsolicited response that follows
/// reports the broadcast. One that doesn't require a confirm ends with that response, so a
/// solicited response in its confirm wait doesn't report it. One that does ends with the
/// unsolicited response's confirm, and if that response isn't confirmed, with the confirm of the
/// next solicited response
#[test]
fn unsolicited_response_reports_a_broadcast() {
    for mode in BROADCAST_MODES {
        for (max_retries, end) in [
            (None, Op::UnsolicitedConfirm(ConfirmChoice::Expected)),
            (Some(0), Op::Advance(AdvanceChoice::AtDeadline)),
        ] {
            let ops = vec![
                Op::UnsolicitedConfirm(ConfirmChoice::Expected),
                Op::Broadcast(mode, Function::EnableUnsolicited([true; 3])),
                class_1_events(1),
                probe(),
                end,
                probe(),
                Op::SolicitedConfirm(ConfirmChoice::Expected),
                probe(),
            ];
            check_model(unsolicited_with_retries(max_retries), ops);
        }
    }
}

/// A broadcast in the null unsolicited response's confirm wait, processed or not, discards a READ
/// held there. The null response didn't report the broadcast, so its confirm leaves it to the next
/// solicited response: the answer to a READ received after the broadcast, at that confirm, or to
/// the next request
#[test]
fn broadcast_in_the_null_unsolicited_confirm_wait_is_reported_after_its_confirm() {
    let read = || Op::Request(Function::Read(vec![ReadHeader::Class(0, None)]));
    // processed, and an unsupported function
    for function in [Function::ClearRestart, Function::DelayMeasure] {
        for mode in BROADCAST_MODES {
            for read_after in [false, true] {
                let mut ops = vec![read(), Op::Broadcast(mode, function.clone())];
                if read_after {
                    ops.push(read());
                }
                ops.extend([
                    Op::UnsolicitedConfirm(ConfirmChoice::Expected),
                    Op::SolicitedConfirm(ConfirmChoice::Expected),
                    probe(),
                    Op::SolicitedConfirm(ConfirmChoice::Expected),
                    probe(),
                ]);
                check_model(unsolicited_with_retries(None), ops);
            }
        }
    }
}

/// In the unsolicited confirm wait, a solicited response that reports a broadcast that requires a
/// confirm awaits that confirm until its confirm timeout. A confirm after that doesn't end the
/// broadcast (Table 6-1 row 30), so the next response reports it again, and a repeat of the request
/// sends the response again, which awaits the confirm again (row 28)
#[test]
fn solicited_confirm_in_the_unsolicited_confirm_wait_after_its_timeout() {
    let start = [
        unsolicited_class_1_event(),
        vec![
            Op::Broadcast(BroadcastConfirmMode::Mandatory, Function::ClearRestart),
            probe(),
            // the unsolicited response is sent again, and the solicited response's confirm is late
            Op::Advance(AdvanceChoice::AtDeadline),
            Op::Advance(AdvanceChoice::Millis(1000)),
        ],
    ]
    .concat();
    let late = vec![
        Op::SolicitedConfirm(ConfirmChoice::Expected),
        Op::UnsolicitedConfirm(ConfirmChoice::Expected),
        probe(),
        Op::SolicitedConfirm(ConfirmChoice::Expected),
        probe(),
    ];
    let repeat = vec![
        Op::Repeat,
        Op::SolicitedConfirm(ConfirmChoice::Expected),
        Op::UnsolicitedConfirm(ConfirmChoice::Expected),
        probe(),
    ];
    for next in [late, repeat] {
        let ops = [start.clone(), next].concat();
        check_model(unsolicited_with_retries(None), ops);
    }
}

/// In the unsolicited confirm wait, only the confirm awaited ends a broadcast that requires one,
/// and the next response reports a broadcast that a confirm didn't end:
/// - a confirm with another sequence number doesn't, and the wait for the one awaited goes on
///   (Table 6-1 row 21);
/// - nor does the confirm of an earlier response, once a request has ended the wait for it, whether
///   the request is answered (row 26) or a READ held until the unsolicited confirm wait ends (row
///   25);
/// - nor the confirm of a response that reported it before the unsolicited confirm wait started;
/// - nor a confirm before any response reported it;
/// - nor, in idle, the confirm awaited in an unsolicited confirm wait that has ended (rows 22 and
///   33 are skipped)
#[test]
fn only_the_awaited_solicited_confirm_in_the_unsolicited_confirm_wait_ends_a_broadcast() {
    let mandatory = || Op::Broadcast(BroadcastConfirmMode::Mandatory, Function::ClearRestart);
    let other_seq = || Op::SolicitedConfirm(ConfirmChoice::Offset(1));
    let earlier = || Op::SolicitedConfirm(ConfirmChoice::Offset(15));
    // the last request's sequence number, outside the solicited confirm wait
    let expected = || Op::SolicitedConfirm(ConfirmChoice::Expected);
    let unsolicited_confirm = || Op::UnsolicitedConfirm(ConfirmChoice::Expected);
    let answered = vec![
        mandatory(),
        probe(),
        other_seq(),
        probe(),
        earlier(),
        probe(),
        other_seq(),
        expected(),
        probe(),
    ];
    let held = vec![
        mandatory(),
        probe(),
        class_1_read(),
        earlier(),
        unsolicited_confirm(),
        expected(),
        probe(),
    ];
    let reported_before_the_wait = vec![
        unsolicited_confirm(),
        Op::Request(Function::EnableUnsolicited([true; 3])),
        mandatory(),
        // its solicited confirm wait times out
        probe(),
        Op::Advance(AdvanceChoice::AtDeadline),
        // an unsolicited response that reports the broadcast too
        class_1_events(1),
        expected(),
        probe(),
        // the awaited confirm ends the broadcast, which the unsolicited response also reported
        expected(),
        probe(),
        unsolicited_confirm(),
    ];
    let before_any_report = vec![
        mandatory(),
        expected(),
        probe(),
        expected(),
        unsolicited_confirm(),
        probe(),
    ];
    let after_the_wait = vec![
        mandatory(),
        probe(),
        unsolicited_confirm(),
        expected(),
        probe(),
        expected(),
        probe(),
    ];
    for ops in [
        answered,
        held,
        reported_before_the_wait,
        before_any_report,
        after_the_wait,
    ] {
        check_model(unsolicited_with_retries(None), ops);
    }
}

/// A broadcast DISABLE_UNSOLICITED, processed:
/// - in idle, the classes it names send no unsolicited response for a later event, which the next
///   response reports with the broadcast;
/// - in the confirm wait of an unsolicited response with an event, the wait times out without a
///   retry and no other series starts; a READ then reports the event with the broadcast;
/// - in the null response's wait, the wait times out and the next null response, sent at once,
///   reports the broadcast
#[test]
fn broadcast_disable_unsolicited_stops_unsolicited_responses() {
    let disable = || {
        Op::Broadcast(
            BroadcastConfirmMode::NotRequired,
            Function::DisableUnsolicited([true; 3]),
        )
    };
    let idle = vec![
        Op::UnsolicitedConfirm(ConfirmChoice::Expected),
        Op::Request(Function::EnableUnsolicited([true; 3])),
        disable(),
        class_1_events(1),
        Op::Advance(SILENCE),
        probe(),
    ];
    let data = [
        unsolicited_class_1_event(),
        vec![disable()],
        to_the_deadline(),
        vec![
            Op::Advance(SILENCE),
            class_1_read(),
            Op::SolicitedConfirm(ConfirmChoice::Expected),
        ],
    ]
    .concat();
    let null = [
        vec![disable()],
        to_the_deadline(),
        vec![Op::UnsolicitedConfirm(ConfirmChoice::Expected), probe()],
    ]
    .concat();
    for ops in [idle, data, null] {
        check_model(unsolicited_with_retries(None), ops);
    }
}

/// A broadcast DISABLE_UNSOLICITED that the outstation ignores, as broadcasts are disabled, leaves
/// the unsolicited response's retries
#[test]
fn ignored_broadcast_disable_unsolicited_leaves_the_retries() {
    let setup = Setup {
        broadcast: false,
        ..unsolicited_with_retries(Some(1))
    };
    let disable = Op::Broadcast(
        BroadcastConfirmMode::NotRequired,
        Function::DisableUnsolicited([true; 3]),
    );
    let ops = [
        unsolicited_class_1_event(),
        vec![disable],
        to_the_deadline(),
        vec![Op::UnsolicitedConfirm(ConfirmChoice::Expected)],
    ]
    .concat();
    check_model(setup, ops);
}
