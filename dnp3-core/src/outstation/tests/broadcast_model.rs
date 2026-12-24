// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Broadcasts against a decision table for what each reports and does, and a small model of the
//! confirm waits, the unsolicited retries and the deferred READ they meet
//!
//! The claim: for every request sent to each of the three broadcast addresses, the outstation
//! - reports the `BroadcastAction` the decision table gives. A request is rejected with broadcasts
//!   disabled by configuration, object headers that don't parse, a function it doesn't process in
//!   a broadcast or that its configuration doesn't support (ENABLE and DISABLE_UNSOLICITED without
//!   unsolicited support, ASSIGN_CLASS without the application's support), or over budget (more
//!   object headers than `max_non_read_headers`, or, for an ASSIGN_CLASS, a freeze or a READ, more
//!   work than 16,384: 1,024 for each header of all objects or with a count, class markers and
//!   freeze schedules among them, a range's width up to 1,024, 4 per index of a list and nothing
//!   for the rest). Otherwise it reports what a direct copy of the request would be told by its IIN2:
//!   refused for IIN2.1 or IIN2.2, processed for none. A single rejection gets its exact action.
//!   When several apply, no protocol rule or documented contract says which one wins, so any of
//!   them is accepted;
//! - runs only what it processed or refused: the callbacks of each header a direct copy would run
//!   (time and restart IIN writes, freezes, controls, class assignments), in order, before
//!   `on_broadcast`, the restart IIN cleared and the unsolicited classes enabled or disabled. A
//!   rejected broadcast runs nothing. A function code the outstation doesn't know calls nothing;
//! - never answers it, and sets IIN1.0 for it whether or not it's processed (IEEE 1815-2012
//!   4.5.1). IIN1.0 ends with the first response that carries it, unless the broadcast requires a
//!   confirm (Table 4-13; the optional-confirm address is taken as the one that doesn't). Then
//!   every solicited response asks for a confirm, and IIN1.0 ends when the master confirms a
//!   response that carried it for that broadcast, not for an earlier one;
//! - handles a broadcast with a known function as a request that gets no response: it ends the
//!   solicited confirm wait, returning its events, and calls `on_request_from_idle` there and in
//!   idle; it discards a READ deferred in the unsolicited confirm wait (a broadcast READ too,
//!   Table 6-1 rows 24 and 25), and leaves that wait's deadline and retries alone, except that a
//!   DISABLE_UNSOLICITED the outstation processed or refused stops the retries whatever classes it
//!   names (TB2015-002a rule 15). An unknown function code leaves the phase and a deferred READ
//!   alone.
//!
//! The oracle is independent of the outstation. The decision table and the per-header effects are
//! written out from the rules above, and the expected actions built directly. The model of the
//! session keeps one event (binary input 0, in a class each case chooses) by state, the confirm
//! wait with its sequence number and deadline, the broadcast each response reported, the
//! unsolicited retries left, the deferred READ, the unsolicited state and the enabled classes. From
//! those it predicts every response the outstation sends, byte for byte with its send time, every
//! callback in order, and the deadline the outstation waits for after each step. The confirm
//! callbacks (`on_solicited_confirmed`, `on_unsolicited_confirmed`) may come before or after the
//! batch that clears the events, which no contract orders. Response headers and some request bytes
//! come from the harness builders, which are test code.
//!
//! Each case begins in one of these situations: the null unsolicited response's confirm wait, with
//! or without a deferred READ; idle, with or without the event, whose class isn't enabled; the
//! solicited confirm wait of a READ that carried the event; and the unsolicited confirm wait of a
//! response that carried it, with or without a deferred READ. Without unsolicited support it
//! begins idle or in the READ's wait. Then 2 to 8 steps: broadcasts, often ENABLE or
//! DISABLE_UNSOLICITED of the event's class or another, repeats of the last one, READs of classes
//! 1 to 3, confirms (the one awaited or the one before it, of either kind), advances to the next
//! deadline and pauses halfway to it. Some steps are runs, and half the cases start with one of the
//! first two in the situation's wait:
//! - a pause, a broadcast (often a DISABLE_UNSOLICITED, processed, refused, over the maximum or of
//!   another class) and an advance to the deadline, where a wait the broadcast restarted or whose
//!   retries it changed would show;
//! - a READ, deferred in the unsolicited confirm wait, then a broadcast READ, another READ, a
//!   broadcast of an unknown code, one over the header maximum, one whose objects don't parse or a
//!   DISABLE_UNSOLICITED of another class, then the confirm or the timeout that shows whether the
//!   READ is still deferred;
//! - a broadcast and the confirm awaited; a broadcast, an advance, which can send a response that
//!   reports it, another broadcast and the confirm awaited;
//! - a mandatory broadcast, a READ that reports it, a mandatory broadcast of an unknown code, which
//!   leaves the wait, the READ's confirm and another READ, which must report the second; and the
//!   same with the null unsolicited response sent again at its timeout.
//!
//! Two advances, a READ, the confirms awaited of both kinds and another READ end each case, whose
//! answers show the retries left and the IIN1.0 before and after its confirm. The setup varies
//! whether broadcasts are processed, unsolicited support, the application's ASSIGN_CLASS support,
//! the event's class, the unsolicited retries (0, 1, 2 or unlimited) and `max_non_read_headers` (1
//! to 3, or 15 to 19 around the headers of requests at the work budget, so either limit can reject
//! a request the other admits, most often 17 to 19, where the work limit alone rejects one).
//! Broadcasts are mostly of the functions processed in a broadcast, each with headers a direct copy
//! accepts or refuses, and a header count that's often the maximum or one either side of it,
//! RECORD_CURRENT_TIME and DIRECT_OPERATE_NR included; an ASSIGN_CLASS often asks for one less than
//! the work budget, as much or one more (a class marker, headers of all binary inputs and ranges of
//! them), and a freeze, with or without a schedule, often for as much as the budget or one more, or
//! as much as the budget and a header of counter events, which a freeze refuses. Some are of
//! functions processed only when sent directly, the freezes with a response among them with the
//! headers they take, some of codes the outstation doesn't know, and some have a last object header
//! cut short, which overlaps with the other rejections. A broadcast fits one frame, the only one
//! the transport accepts, so the default maximum of 128 headers is out of reach.
//!
//! Not modelled: index lists, and ranges wide enough to reach the cap of 1,024 on a range's work
//! (the unit tests of admission pin both); invalid request fragments and CONFIRMs to a broadcast
//! address, broadcasts on a channel of several outstations, events after the first, the class of
//! later events an ASSIGN_CLASS sets, and the time a RECORD_CURRENT_TIME records (`broadcast.rs`
//! pins those); freeze schedules other than one and the application's freeze and control errors
//! (the function tests in `freeze.rs` and `controls.rs` pin those); direct requests other than READ
//! and the ENABLE_UNSOLICITED of the event's class that starts some cases, so no solicited response
//! asks for a confirm during the unsolicited confirm wait (`session_model.rs` covers that).

#![expect(
    clippy::arithmetic_side_effects,
    reason = "the model adds durations, sequence numbers modulo 16 and work"
)]

use core::time::Duration;

use proptest::prelude::*;

use crate::app::{FreezeInterval, FunctionCode, Period, Timestamp};
use crate::link::header::BroadcastConfirmMode;
use crate::outstation::database::{Add, BinaryInputConfig, CounterConfig, Database, EventClass};
use crate::outstation::tests::harness::*;
use crate::outstation::traits::{BroadcastAction, OperateType};
use crate::outstation::{FreezeType, PointIndices, PointType};

/// the confirm timeout, in seconds
const CONFIRM_SECS: u64 = 5;
const CONFIRM_TIMEOUT: Duration = Duration::from_secs(CONFIRM_SECS);
/// the unsolicited retry delay, in seconds, distinct from the confirm timeout
const RETRY_SECS: u64 = 7;
const RETRY_DELAY: Duration = Duration::from_secs(RETRY_SECS);
/// how long an advance runs when the model expects no deadline
const QUIET: Duration = Duration::from_secs(20);
/// binary inputs 0 to 255: 0 in the event's class, the others in class 1
const BINARIES: usize = 256;
/// counters 0 to 15, in no class
const COUNTERS: usize = 16;
/// the work of a header of all objects or with a count, and the most of a range
const WIDE: usize = 1024;
/// the most work one request may ask for
const WORK_BUDGET: usize = 16 * WIDE;
/// the most application bytes a single transport segment carries, which a broadcast must fit
const MAX_BROADCAST_BYTES: usize = 249;
/// the time a g50v1 header writes
const TIME: u64 = 0x0177_DA0E_24C0;
/// the start time of a g50v2 header
const FREEZE_START: u64 = 0xFF;
/// the interval of a g50v2 header, in milliseconds
const FREEZE_INTERVAL: u32 = 0xDDCC_BBAA;
/// the code of a function the outstation doesn't know
const UNKNOWN_CODE: u8 = 0x70;

#[derive(Copy, Clone, Debug)]
struct Setup {
    /// broadcast requests are processed
    broadcast: bool,
    /// unsolicited responses are supported
    unsolicited: bool,
    /// the application supports ASSIGN_CLASS
    assign_class: bool,
    /// the class of the event, 1 to 3
    class: u8,
    max_headers: u16,
    max_retries: Option<usize>,
}

impl Setup {
    /// a class other than the event's
    fn other_class(self) -> u8 {
        self.class % 3 + 1
    }
}

/// An object header of a generated request
#[derive(Copy, Clone, Debug, PartialEq)]
enum Header {
    /// g80v1 index 7 written to 0, which clears the restart IIN
    ClearRestart,
    /// one g50v1, the absolute time
    Time,
    /// g1v1 index 0, a binary input value, which neither a WRITE nor a control accepts
    BinaryValue,
    /// g20v0, all objects
    AllCounters,
    /// g20v0, an 8-bit start and stop
    CounterRange(u8, u8),
    /// g22v0, all objects: counter events, which can't be frozen
    AllCounterEvents,
    /// one g50v2, the time and interval of a freeze
    FreezeTime,
    /// g60v1 to g60v4: class 0 to 3
    Class(u8),
    /// g1v0, all objects
    AllBinary,
    /// g1v0, an 8-bit start and stop
    BinaryRange(u8, u8),
    /// one g41v2 at index 7, value 513
    Control,
}

impl Header {
    fn bytes(self) -> Vec<u8> {
        match self {
            Self::ClearRestart => vec![80, 1, 0x00, 7, 7, 0x00],
            Self::Time => [&[50, 1, 0x07, 1], &TIME.to_le_bytes()[..6]].concat(),
            Self::BinaryValue => vec![1, 1, 0x00, 0, 0, 0x00],
            Self::AllCounters => header::ALL_COUNTERS.to_vec(),
            Self::CounterRange(start, stop) => vec![20, 0, 0x00, start, stop],
            Self::AllCounterEvents => vec![22, 0, 0x06],
            Self::FreezeTime => [
                &[50, 2, 0x07, 1],
                &FREEZE_START.to_le_bytes()[..6],
                &FREEZE_INTERVAL.to_le_bytes(),
            ]
            .concat(),
            Self::Class(class) => vec![60, class + 1, 0x06],
            Self::AllBinary => header::ALL_BINARY.to_vec(),
            Self::BinaryRange(start, stop) => vec![1, 0, 0x00, start, stop],
            Self::Control => g41v2_object(7, status::SUCCESS).to_vec(),
        }
    }

    /// The work the header asks for in a request whose function does work, by its shape alone:
    /// a range its width, which is never more than 256 here
    fn work(self) -> usize {
        match self {
            Self::ClearRestart | Self::BinaryValue => 1,
            Self::CounterRange(start, stop) | Self::BinaryRange(start, stop) => {
                usize::from(stop - start) + 1
            }
            Self::Time
            | Self::AllCounters
            | Self::AllCounterEvents
            | Self::FreezeTime
            | Self::Class(_)
            | Self::AllBinary => WIDE,
            Self::Control => 0,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq)]
enum Code {
    Known(FunctionCode),
    /// a function code the outstation doesn't know
    Unknown(u8),
}

#[derive(Clone, Debug)]
struct Request {
    seq: u8,
    code: Code,
    headers: Vec<Header>,
    /// a last object header cut short after its group and variation
    cut_short: bool,
}

impl Request {
    fn new(function: FunctionCode, headers: Vec<Header>) -> Self {
        Self {
            seq: 0,
            code: Code::Known(function),
            headers,
            cut_short: false,
        }
    }

    fn unknown() -> Self {
        Self {
            code: Code::Unknown(UNKNOWN_CODE),
            ..Self::new(FunctionCode::Read, Vec::new())
        }
    }

    fn bytes(&self) -> Vec<u8> {
        let code = match self.code {
            Code::Known(function) => function.as_u8(),
            Code::Unknown(code) => code,
        };
        let mut bytes = vec![0xC0 | self.seq, code];
        for header in &self.headers {
            bytes.extend(header.bytes());
        }
        if self.cut_short {
            bytes.extend_from_slice(&[20, 0]);
        }
        bytes
    }
}

/// What the test sends or does
#[derive(Clone, Debug)]
enum Op {
    Broadcast(BroadcastConfirmMode, Request),
    /// a READ of classes 1 to 3 with the next sequence number
    Read,
    /// ENABLE_UNSOLICITED of the event's class, one header, with the next sequence number, only
    /// in idle
    Enable,
    /// binary input 0 changes, which makes the one event, only once
    Update,
    /// a confirm of the response awaited, or of the last one of its kind, or, if `stale`, with
    /// the sequence number before that
    Confirm {
        uns: bool,
        stale: bool,
    },
    /// the clock moves to the model's next deadline, or by `QUIET` if it has none
    Advance,
    /// the clock moves halfway to the model's next deadline, or by `QUIET` if it has none
    Pause,
}

/// A generated step: an op, or the last broadcast again, to the same address
#[derive(Clone, Debug)]
enum Step {
    Op(Op),
    Repeat,
}

/// What the outstation calls
#[derive(Clone, Debug, PartialEq)]
enum Expected {
    Callback(Event),
    /// `on_broadcast` of the function, with any of the actions
    Broadcast(FunctionCode, Vec<BroadcastAction>),
    /// a confirm callback, before or after the batch that clears the confirmed events
    Confirmed(Event, Vec<Event>),
}

/// The one event, binary input 0's
#[derive(Copy, Clone, Debug, PartialEq)]
enum EventState {
    Absent,
    /// in the buffer, not in a response awaiting a confirm
    Unwritten,
    /// in the response awaiting a confirm
    Written,
}

/// When the outstation may send an unsolicited response
#[derive(Copy, Clone, Debug, PartialEq)]
enum Unsolicited {
    /// not supported
    Disabled,
    /// the null response is due, or awaits its confirm
    NullRequired,
    Ready,
    /// a series failed: the next may start at this time
    RetryDelay(Duration),
}

#[derive(Copy, Clone, Debug, PartialEq)]
enum UnsolicitedKind {
    Null,
    /// the event, with the retries left, if limited
    Event(Option<usize>),
}

#[derive(Copy, Clone, Debug, PartialEq)]
enum Phase {
    Idle,
    Solicited {
        seq: u8,
        deadline: Duration,
        /// the broadcast whose IIN1.0 the response carried, by number
        reported: Option<u64>,
    },
    Unsolicited {
        seq: u8,
        deadline: Duration,
        reported: Option<u64>,
        kind: UnsolicitedKind,
    },
}

struct Model {
    setup: Setup,
    now: Duration,
    restart: bool,
    /// the last broadcast, while IIN1.0 reports it: whether it requires a confirm, and its number
    pending: Option<(bool, u64)>,
    broadcasts: u64,
    classes: [bool; 3],
    event: EventState,
    phase: Phase,
    /// the sequence number of the READ deferred in the unsolicited confirm wait
    deferred: Option<u8>,
    unsolicited: Unsolicited,
    /// the sequence numbers of the next direct request and unsolicited response
    request_seq: u8,
    unsolicited_seq: u8,
    /// the sequence numbers of the last solicited and unsolicited responses
    last_solicited: u8,
    last_unsolicited: u8,
    /// the bytes of the last unsolicited response, which a retry sends again
    last_unsolicited_bytes: Vec<u8>,
    responses: Vec<(Duration, Vec<u8>)>,
    callbacks: Vec<Expected>,
}

impl Model {
    fn new(setup: Setup) -> Self {
        let mut model = Self {
            setup,
            now: Duration::ZERO,
            restart: true,
            pending: None,
            broadcasts: 0,
            classes: [false; 3],
            event: EventState::Absent,
            phase: Phase::Idle,
            deferred: None,
            unsolicited: if setup.unsolicited {
                Unsolicited::NullRequired
            } else {
                Unsolicited::Disabled
            },
            request_seq: 0,
            unsolicited_seq: 0,
            last_solicited: 0,
            last_unsolicited: 0,
            last_unsolicited_bytes: Vec::new(),
            responses: Vec::new(),
            callbacks: Vec::new(),
        };
        // the outstation starts idle
        model.idle_poll();
        model
    }

    /// The sequence number a confirm of `uns` names
    fn confirm_seq(&self, uns: bool, stale: bool) -> u8 {
        let seq = match (uns, self.phase) {
            (false, Phase::Solicited { seq, .. }) | (true, Phase::Unsolicited { seq, .. }) => seq,
            (false, _) => self.last_solicited,
            (true, _) => self.last_unsolicited,
        };
        if stale {
            (seq + 15) % 16
        } else {
            seq
        }
    }

    /// The next time the outstation acts without input, if any
    fn next_deadline(&self) -> Option<Duration> {
        match self.phase {
            Phase::Solicited { deadline, .. } | Phase::Unsolicited { deadline, .. } => {
                Some(deadline)
            }
            Phase::Idle => match self.unsolicited {
                Unsolicited::RetryDelay(deadline) => Some(deadline),
                Unsolicited::Disabled | Unsolicited::NullRequired | Unsolicited::Ready => None,
            },
        }
    }

    /// Half the time to the next deadline, or `QUIET` if there's none
    fn pause(&self) -> Duration {
        self.next_deadline()
            .map_or(QUIET, |deadline| (deadline - self.now) / 2)
    }

    fn apply(&mut self, op: &Op) {
        match op {
            Op::Broadcast(mode, request) => self.broadcast(*mode, request),
            Op::Read => self.read(),
            Op::Enable => self.enable(),
            Op::Update => {
                assert_eq!(self.event, EventState::Absent, "only one update");
                self.event = EventState::Unwritten;
                self.idle_poll();
            }
            Op::Confirm { uns, stale } => {
                let seq = self.confirm_seq(*uns, *stale);
                self.confirm(*uns, seq);
            }
            Op::Advance => match self.next_deadline() {
                Some(deadline) => {
                    self.now = deadline;
                    self.timeout();
                }
                None => self.now += QUIET,
            },
            Op::Pause => self.now += self.pause(),
        }
    }

    fn callback(&mut self, event: Event) {
        self.callbacks.push(Expected::Callback(event));
    }

    // ---------- broadcasts ----------

    fn broadcast(&mut self, mode: BroadcastConfirmMode, request: &Request) {
        // IIN1.0 for any request to a broadcast address, processed or not (4.5.1)
        self.broadcasts += 1;
        self.pending = Some((mode == BroadcastConfirmMode::Mandatory, self.broadcasts));

        // an unknown function code isn't a request the phase sees
        let Code::Known(function) = request.code else {
            return;
        };

        match self.phase {
            // a new request ends the wait and returns its events
            Phase::Solicited { .. } => {
                self.callback(Event::SolicitedConfirmWaitNewRequest);
                self.reset_database();
                self.phase = Phase::Idle;
                self.callback(from_idle(function, request.seq));
                self.process(function, request);
                self.idle_poll();
            }
            Phase::Unsolicited { .. } => {
                // any request other than a READ discards the deferred READ
                self.deferred = None;
                let ran = self.process(function, request);
                if let Phase::Unsolicited {
                    kind: UnsolicitedKind::Event(retries),
                    ..
                } = &mut self.phase
                {
                    if function == FunctionCode::DisableUnsolicited && ran {
                        *retries = Some(0);
                    }
                }
            }
            Phase::Idle => {
                self.callback(from_idle(function, request.seq));
                self.process(function, request);
                self.idle_poll();
            }
        }
    }

    /// The decision table: the action for `request`, and what it runs. Returns whether it ran
    /// (processed or refused)
    fn process(&mut self, function: FunctionCode, request: &Request) -> bool {
        let rejections = self.rejections(function, request);
        if !rejections.is_empty() {
            self.callbacks
                .push(Expected::Broadcast(function, rejections));
            return false;
        }
        let refused = self.run(function, &request.headers);
        let action = if refused {
            BroadcastAction::Refused
        } else {
            BroadcastAction::Processed
        };
        self.callbacks
            .push(Expected::Broadcast(function, vec![action]));
        true
    }

    /// Every rejection that applies to `request`, which runs nothing
    fn rejections(&self, function: FunctionCode, request: &Request) -> Vec<BroadcastAction> {
        let processed_in_broadcast = matches!(
            function,
            FunctionCode::Write
                | FunctionCode::DirectOperateNoResponse
                | FunctionCode::ImmediateFreezeNoResponse
                | FunctionCode::FreezeClearNoResponse
                | FunctionCode::FreezeAtTimeNoResponse
                | FunctionCode::RecordCurrentTime
                | FunctionCode::DisableUnsolicited
                | FunctionCode::EnableUnsolicited
                | FunctionCode::AssignClass
        );
        let supported = match function {
            FunctionCode::EnableUnsolicited | FunctionCode::DisableUnsolicited => {
                self.setup.unsolicited
            }
            FunctionCode::AssignClass => self.setup.assign_class,
            _ => processed_in_broadcast,
        };
        let mut rejections = Vec::new();
        if !self.setup.broadcast {
            rejections.push(BroadcastAction::IgnoredByConfiguration);
        }
        if request.cut_short {
            rejections.push(BroadcastAction::BadObjectHeaders);
        }
        if !supported {
            rejections.push(BroadcastAction::UnsupportedFunction(function));
        }
        // headers that don't parse aren't priced
        if !request.cut_short {
            // a READ's headers don't count toward the maximum
            let headers = function != FunctionCode::Read
                && request.headers.len() > usize::from(self.setup.max_headers);
            let does_work = matches!(
                function,
                FunctionCode::Read
                    | FunctionCode::AssignClass
                    | FunctionCode::ImmediateFreeze
                    | FunctionCode::ImmediateFreezeNoResponse
                    | FunctionCode::FreezeClear
                    | FunctionCode::FreezeClearNoResponse
                    | FunctionCode::FreezeAtTime
                    | FunctionCode::FreezeAtTimeNoResponse
            );
            let work = request
                .headers
                .iter()
                .fold(0, |total, header| total + header.work());
            if headers || (does_work && work > WORK_BUDGET) {
                rejections.push(BroadcastAction::OverBudget);
            }
        }
        rejections
    }

    /// Run `headers` of `function`, a function processed in a broadcast, as a direct copy would,
    /// returning whether that copy would be refused with IIN2.1 or IIN2.2
    fn run(&mut self, function: FunctionCode, headers: &[Header]) -> bool {
        let mut refused = false;
        match function {
            FunctionCode::Write => {
                for header in headers {
                    match header {
                        Header::ClearRestart => {
                            self.restart = false;
                            self.callback(Event::ClearRestartIIN);
                        }
                        Header::Time => {
                            self.callback(Event::WriteAbsoluteTime(Timestamp::new(TIME)));
                        }
                        _ => refused = true,
                    }
                }
            }
            FunctionCode::ImmediateFreezeNoResponse | FunctionCode::FreezeClearNoResponse => {
                let freeze = if function == FunctionCode::ImmediateFreezeNoResponse {
                    FreezeType::ImmediateFreeze
                } else {
                    FreezeType::FreezeAndClear
                };
                for header in headers {
                    match counters(*header) {
                        Some(indices) => self.callback(Event::Freeze(indices, freeze)),
                        None => refused = true,
                    }
                }
            }
            FunctionCode::FreezeAtTimeNoResponse => {
                let mut scheduled = false;
                for header in headers {
                    match (header, counters(*header)) {
                        (Header::FreezeTime, _) => scheduled = true,
                        (_, Some(indices)) if scheduled => {
                            let interval = FreezeInterval::PeriodicallyFreeze(
                                Timestamp::new(FREEZE_START),
                                FREEZE_INTERVAL,
                            );
                            self.callback(Event::Freeze(
                                indices,
                                FreezeType::FreezeAtTime(interval),
                            ));
                        }
                        _ => refused = true,
                    }
                }
            }
            // the time is recorded, but it takes no object headers
            FunctionCode::RecordCurrentTime => refused = !headers.is_empty(),
            FunctionCode::EnableUnsolicited | FunctionCode::DisableUnsolicited => {
                let enable = function == FunctionCode::EnableUnsolicited;
                for header in headers {
                    match header {
                        Header::Class(class @ 1..=3) => {
                            self.classes[usize::from(class - 1)] = enable;
                        }
                        _ => refused = true,
                    }
                }
            }
            FunctionCode::AssignClass => {
                // nothing runs unless a class comes first; every header after it assigns
                // installed binary inputs or names a class
                if !matches!(headers.first(), Some(Header::Class(_))) {
                    return true;
                }
                self.callback(Event::BeginAssignClass);
                let mut class = None;
                for header in headers {
                    let assign =
                        |indices| Event::AssignClass(PointType::BinaryInput, indices, class);
                    match *header {
                        Header::Class(n) => class = event_class(n),
                        Header::AllBinary => self.callback(assign(PointIndices::All)),
                        Header::BinaryRange(start, stop) => self.callback(assign(
                            PointIndices::Range(u16::from(start), u16::from(stop)),
                        )),
                        header => panic!("not generated for ASSIGN_CLASS: {header:?}"),
                    }
                }
                self.callback(Event::EndAssignClass);
            }
            FunctionCode::DirectOperateNoResponse => {
                // a header that isn't a control refuses the whole request
                if headers.iter().any(|h| *h != Header::Control) {
                    return true;
                }
                self.callback(Event::BeginControls);
                for _ in headers {
                    self.callback(Event::Operate(
                        G41V2_INDEX_7,
                        OperateType::DirectOperateNoAck,
                    ));
                }
                self.callback(Event::EndControls);
            }
            function => panic!("not processed in a broadcast: {function:?}"),
        }
        refused
    }

    // ---------- requests and confirms ----------

    fn next_request_seq(&mut self) -> u8 {
        let seq = self.request_seq;
        self.request_seq = (seq + 1) % 16;
        seq
    }

    fn read(&mut self) {
        let seq = self.next_request_seq();
        match self.phase {
            Phase::Idle => {
                self.callback(from_idle(FunctionCode::Read, seq));
                self.respond_to_read(seq);
                self.idle_poll();
            }
            Phase::Solicited { .. } => {
                self.callback(Event::SolicitedConfirmWaitNewRequest);
                self.reset_database();
                self.phase = Phase::Idle;
                self.callback(from_idle(FunctionCode::Read, seq));
                self.respond_to_read(seq);
                self.idle_poll();
            }
            // deferred until the wait ends, replacing any READ deferred before
            Phase::Unsolicited { .. } => self.deferred = Some(seq),
        }
    }

    fn enable(&mut self) {
        assert_eq!(self.phase, Phase::Idle, "only generated in idle");
        let seq = self.next_request_seq();
        self.callback(from_idle(FunctionCode::EnableUnsolicited, seq));
        self.classes[usize::from(self.setup.class - 1)] = true;
        let (iin1, reported) = self.iin1();
        let con = reported.is_some();
        self.solicited(seq, con, reported, solicited(seq, con, iin1, 0).to_vec());
        self.idle_poll();
    }

    fn confirm(&mut self, uns: bool, seq: u8) {
        match self.phase {
            Phase::Idle => self.callback(Event::UnexpectedConfirm(uns, seq)),
            Phase::Solicited {
                seq: expected,
                reported,
                ..
            } => {
                if uns {
                    self.callback(Event::UnexpectedConfirm(uns, seq));
                } else if seq != expected {
                    self.callback(Event::WrongSolicitedConfirmSeq(expected, seq));
                } else {
                    self.confirmed(reported);
                    let batch = self.clear_written_event();
                    self.callbacks.push(Expected::Confirmed(
                        Event::SolicitedConfirmReceived(seq),
                        batch,
                    ));
                    self.phase = Phase::Idle;
                    self.idle_poll();
                }
            }
            Phase::Unsolicited {
                seq: expected,
                reported,
                kind,
                ..
            } => {
                // no solicited response asked for a confirm during the wait
                if !uns || seq != expected {
                    self.callback(Event::UnexpectedConfirm(uns, seq));
                    return;
                }
                self.confirmed(reported);
                let received = Event::UnsolicitedConfirmReceived(seq);
                if kind == UnsolicitedKind::Null {
                    self.callback(received);
                    self.unsolicited = Unsolicited::Ready;
                } else {
                    let batch = self.clear_written_event();
                    self.callbacks.push(Expected::Confirmed(received, batch));
                }
                self.phase = Phase::Idle;
                self.idle_poll();
            }
        }
    }

    /// The master confirmed a response that carried IIN1.0 for the broadcast `reported`, if any
    fn confirmed(&mut self, reported: Option<u64>) {
        if reported.is_some() && self.pending.map(|(_, id)| id) == reported {
            self.pending = None;
        }
    }

    /// Clear the event the confirmed response carried, returning the callbacks of the batch
    fn clear_written_event(&mut self) -> Vec<Event> {
        let mut batch = vec![Event::BeginConfirm];
        if self.event == EventState::Written {
            self.event = EventState::Absent;
            batch.push(Event::Cleared(0));
        }
        batch.push(Event::EndConfirm(empty_buffer_state()));
        batch
    }

    /// a timeout or a new request returns the written event to the buffer
    fn reset_database(&mut self) {
        if self.event == EventState::Written {
            self.event = EventState::Unwritten;
        }
    }

    fn timeout(&mut self) {
        match self.phase {
            Phase::Idle => self.idle_poll(),
            Phase::Solicited { seq, .. } => {
                self.callback(Event::SolicitedConfirmTimeout(seq));
                self.reset_database();
                self.phase = Phase::Idle;
                self.idle_poll();
            }
            // the null response is sent again with the next sequence number
            Phase::Unsolicited {
                seq,
                kind: UnsolicitedKind::Null,
                ..
            } => {
                self.callback(Event::UnsolicitedConfirmTimeout(seq, false));
                self.unsolicited = Unsolicited::NullRequired;
                self.phase = Phase::Idle;
                self.idle_poll();
            }
            Phase::Unsolicited {
                seq,
                reported,
                kind: UnsolicitedKind::Event(mut retries),
                ..
            } => {
                // no retry while a READ is deferred (TB2015-002a rule 16)
                let retry = self.deferred.is_none()
                    && match &mut retries {
                        None => true,
                        Some(0) => false,
                        Some(left) => {
                            *left -= 1;
                            true
                        }
                    };
                self.callback(Event::UnsolicitedConfirmTimeout(seq, retry));
                if retry {
                    // the same bytes, which report no broadcast received since
                    self.responses
                        .push((self.now, self.last_unsolicited_bytes.clone()));
                    self.phase = Phase::Unsolicited {
                        seq,
                        deadline: self.now + CONFIRM_TIMEOUT,
                        reported,
                        kind: UnsolicitedKind::Event(retries),
                    };
                    return;
                }
                self.reset_database();
                self.unsolicited = Unsolicited::RetryDelay(self.now + RETRY_DELAY);
                self.phase = Phase::Idle;
                self.idle_poll();
            }
        }
    }

    // ---------- responses ----------

    /// What an idle outstation sends: a deferred READ's answer, then, if that leaves it idle, the
    /// null unsolicited response or an unsolicited response with the event
    fn idle_poll(&mut self) {
        if self.phase != Phase::Idle {
            return;
        }
        if let Some(seq) = self.deferred.take() {
            self.respond_to_read(seq);
            if self.phase != Phase::Idle {
                return;
            }
        }
        match self.unsolicited {
            Unsolicited::Disabled => {}
            Unsolicited::NullRequired => self.send_unsolicited(true),
            Unsolicited::RetryDelay(deadline) if self.now < deadline => {}
            Unsolicited::RetryDelay(_) | Unsolicited::Ready => {
                self.unsolicited = Unsolicited::Ready;
                let enabled = self.classes[usize::from(self.setup.class - 1)];
                if enabled && self.event == EventState::Unwritten {
                    self.send_unsolicited(false);
                }
            }
        }
    }

    /// IIN1 of a response built now, which carries IIN1.0 while a broadcast is pending, and the
    /// broadcast it reports if that requires a confirm, which a solicited response asks for
    fn iin1(&mut self) -> (u8, Option<u64>) {
        let mut iin1 = if self.restart { iin1::RESTART } else { 0 };
        if self.event == EventState::Unwritten {
            iin1 |=
                [iin1::CLASS_1, iin1::CLASS_2, iin1::CLASS_3][usize::from(self.setup.class - 1)];
        }
        let reported = match self.pending {
            None => None,
            Some((mandatory, id)) => {
                iin1 |= iin1::BROADCAST;
                if !mandatory {
                    self.pending = None;
                }
                mandatory.then_some(id)
            }
        };
        (iin1, reported)
    }

    fn respond_to_read(&mut self, seq: u8) {
        let carries = self.event == EventState::Unwritten;
        if carries {
            self.event = EventState::Written;
        }
        let (iin1, reported) = self.iin1();
        let con = carries || reported.is_some();
        let mut bytes = solicited(seq, con, iin1, 0).to_vec();
        if carries {
            bytes.extend(g2v1_events(0..1));
        }
        self.solicited(seq, con, reported, bytes);
    }

    /// Send the solicited response `bytes` with `seq`, which waits for a confirm if `con`
    fn solicited(&mut self, seq: u8, con: bool, reported: Option<u64>, bytes: Vec<u8>) {
        self.responses.push((self.now, bytes));
        self.last_solicited = seq;
        if con {
            self.callback(Event::EnterSolicitedConfirmWait(seq));
            self.phase = Phase::Solicited {
                seq,
                deadline: self.now + CONFIRM_TIMEOUT,
                reported,
            };
        }
    }

    fn send_unsolicited(&mut self, null: bool) {
        let seq = self.unsolicited_seq;
        self.unsolicited_seq = (seq + 1) % 16;
        if !null {
            self.event = EventState::Written;
        }
        let (iin1, reported) = self.iin1();
        let objects = if null { Vec::new() } else { g2v1_events(0..1) };
        let bytes = unsolicited(seq, iin1, &objects);
        self.last_unsolicited_bytes = bytes.clone();
        self.last_unsolicited = seq;
        self.responses.push((self.now, bytes));
        self.callback(Event::EnterUnsolicitedConfirmWait(seq));
        self.phase = Phase::Unsolicited {
            seq,
            deadline: self.now + CONFIRM_TIMEOUT,
            reported,
            kind: if null {
                UnsolicitedKind::Null
            } else {
                UnsolicitedKind::Event(self.setup.max_retries)
            },
        };
    }
}

/// The class a g60 header of `class` names: none for class 0
fn event_class(class: u8) -> Option<EventClass> {
    match class {
        1 => Some(EventClass::Class1),
        2 => Some(EventClass::Class2),
        3 => Some(EventClass::Class3),
        _ => None,
    }
}

/// The counters a freeze header names, if it's a header a freeze accepts
fn counters(header: Header) -> Option<PointIndices> {
    match header {
        Header::AllCounters => Some(PointIndices::All),
        Header::CounterRange(start, stop) => {
            Some(PointIndices::Range(u16::from(start), u16::from(stop)))
        }
        _ => None,
    }
}

// ---------- the test ----------

fn config(setup: Setup) -> ChannelOfOne {
    let mut config = get_default_config()
        .process_broadcast(setup.broadcast)
        .support_unsolicited(setup.unsolicited)
        .max_unsolicited_retries(setup.max_retries)
        .max_non_read_headers(setup.max_headers);
    config.session.confirm_timeout = Period::from_secs(CONFIRM_SECS);
    config.session.unsolicited_retry_delay = Period::from_secs(RETRY_SECS);
    without_keep_alive(config)
}

/// binary input 0 in the event's class, the others in class 1, and the counters
fn add_points(class: u8) -> impl FnOnce(&mut Database) {
    move |db| {
        db.add(0, event_class(class), BinaryInputConfig::default());
        for index in 1..u16::try_from(BINARIES).unwrap() {
            db.add(
                index,
                Some(EventClass::Class1),
                BinaryInputConfig::default(),
            );
        }
        for index in 0..u16::try_from(COUNTERS).unwrap() {
            db.add(index, None, CounterConfig::default());
        }
    }
}

/// Send `op`, and check what the outstation sent and called against the model
fn step(harness: &mut CoreHarness, model: &mut Model, op: &Op, context: &str) {
    let seq = model.request_seq;
    match op {
        Op::Broadcast(mode, request) => harness.send_broadcast(*mode, &request.bytes()),
        Op::Read => harness.send_and_process(&app_request(
            FunctionCode::Read,
            seq,
            &[header::CLASS_1, header::CLASS_2, header::CLASS_3],
        )),
        Op::Enable => {
            let mut classes = [false; 3];
            classes[usize::from(model.setup.class - 1)] = true;
            harness.send_and_process(&enable_unsolicited(seq, classes));
        }
        Op::Update => harness.transaction(|db| set_binary(db, 0, true)),
        Op::Confirm { uns: false, stale } => {
            harness.send_and_process(&confirm(model.confirm_seq(false, *stale)));
        }
        Op::Confirm { uns: true, stale } => {
            harness.send_and_process(&unsolicited_confirm(model.confirm_seq(true, *stale)));
        }
        Op::Pause => harness.advance(model.pause()),
        Op::Advance => harness.advance(
            model
                .next_deadline()
                .map_or(QUIET, |deadline| deadline - model.now),
        ),
    }
    model.apply(op);
    check(harness, model, context);
}

fn check(harness: &mut CoreHarness, model: &mut Model, context: &str) {
    let responses = harness.drain_timed_responses();
    assert_eq!(
        responses,
        core::mem::take(&mut model.responses),
        "{context}: responses"
    );

    let callbacks = harness.drain_events();
    let expected = core::mem::take(&mut model.callbacks);
    let mut actual = callbacks.iter().copied();
    for item in &expected {
        match item {
            Expected::Callback(event) => {
                assert_eq!(actual.next(), Some(*event), "{context}: {callbacks:?}");
            }
            Expected::Broadcast(function, actions) => match actual.next() {
                Some(Event::BroadcastReceived(received, action))
                    if received == *function && actions.contains(&action) => {}
                callback => panic!("{context}: expected {item:?}, got {callback:?}"),
            },
            Expected::Confirmed(received, batch) => {
                let got: Vec<Event> = actual.by_ref().take(batch.len() + 1).collect();
                let before = [&[*received], batch.as_slice()].concat();
                let after = [batch.as_slice(), &[*received]].concat();
                assert!(
                    got == before || got == after,
                    "{context}: expected {item:?}, got {got:?}"
                );
            }
        }
    }
    assert_eq!(actual.next(), None, "{context}: {callbacks:?}");

    assert_eq!(harness.elapsed(), model.now, "{context}: clock");
    assert_eq!(
        harness.deadline().map(|deadline| deadline.to_elapsed()),
        model.next_deadline(),
        "{context}: deadline"
    );
}

fn check_model(setup: Setup, steps: &[Step]) {
    let mut outstation = TestOutstation::with_application(config(setup), |data| {
        data.support_assign_class = setup.assign_class;
    });
    let mut harness = outstation.begin();
    harness.record_requests_from_idle();
    let mut model = Model::new(setup);
    check(&mut harness, &mut model, "start");
    harness.transaction(add_points(setup.class));

    let mut last_broadcast: Option<Op> = None;
    for (index, generated) in steps.iter().enumerate() {
        let op = match generated {
            Step::Op(op) => op.clone(),
            Step::Repeat => match &last_broadcast {
                Some(op) => op.clone(),
                None => continue,
            },
        };
        if matches!(op, Op::Broadcast(..)) {
            last_broadcast = Some(op.clone());
        }
        step(
            &mut harness,
            &mut model,
            &op,
            &format!("op {index}: {op:?}"),
        );
    }
}

// ---------- histories that single steps rarely reach ----------

const CONFIRM_NULL: Op = Op::Confirm {
    uns: true,
    stale: false,
};
const CONFIRM_SOLICITED: Op = Op::Confirm {
    uns: false,
    stale: false,
};

/// a mandatory broadcast that's processed
fn mandatory_record_current_time() -> Op {
    Op::Broadcast(
        BroadcastConfirmMode::Mandatory,
        Request::new(FunctionCode::RecordCurrentTime, Vec::new()),
    )
}

/// a mandatory broadcast of a code the outstation doesn't know, which leaves the phase alone
fn mandatory_unknown() -> Op {
    Op::Broadcast(BroadcastConfirmMode::Mandatory, Request::unknown())
}

/// A mandatory broadcast, a response that reports it, a second mandatory broadcast of an unknown
/// code, which leaves the response's confirm wait, that confirm and a READ, which still reports
/// the second broadcast and asks for a confirm: in a READ's wait, or `unsolicited`, the null
/// response's, sent again at its timeout
fn newer_broadcast_history(unsolicited: bool) -> Vec<Op> {
    if unsolicited {
        vec![
            mandatory_record_current_time(),
            Op::Advance,
            mandatory_unknown(),
            CONFIRM_NULL,
            Op::Read,
        ]
    } else {
        vec![
            mandatory_record_current_time(),
            Op::Read,
            mandatory_unknown(),
            CONFIRM_SOLICITED,
            Op::Read,
        ]
    }
}

/// Catches a confirm that ends the IIN1.0 of a broadcast received after the response it confirms,
/// because that response reported an earlier one, for each kind of response
#[test]
fn a_confirm_ends_only_the_iin_of_the_broadcast_its_response_reported() {
    for unsolicited in [false, true] {
        let setup = Setup {
            broadcast: true,
            unsolicited,
            assign_class: true,
            class: 1,
            max_headers: 3,
            max_retries: Some(0),
        };
        let mut steps: Vec<Step> = newer_broadcast_history(unsolicited)
            .into_iter()
            .map(Step::Op)
            .collect();
        // the IIN1.0 is still set, the READ asks for a confirm, and its confirm ends it
        steps.extend([CONFIRM_SOLICITED, Op::Read].map(Step::Op));
        check_model(setup, &steps);
    }
}

// ---------- generators ----------

fn setup() -> impl Strategy<Value = Setup> {
    (
        prop::bool::weighted(0.75),
        prop::bool::weighted(0.85),
        prop::bool::weighted(0.8),
        1..=3u8,
        // mostly where the work limit alone rejects a request at the budget
        prop_oneof![1 => 1..=3u16, 1 => 15..=16u16, 3 => 17..=19u16],
        // mostly with retries left, which a broadcast in the wait could change
        prop_oneof![
            1 => Just(Some(0)),
            2 => Just(Some(1)),
            1 => Just(Some(2)),
            2 => Just(None),
        ],
    )
        .prop_map(
            |(broadcast, unsolicited, assign_class, class, max_headers, max_retries)| Setup {
                broadcast,
                unsolicited,
                assign_class,
                class,
                max_headers,
                max_retries,
            },
        )
}

/// How many object headers: a few, or the maximum or one either side of it
fn header_count(max: u16) -> impl Strategy<Value = usize> {
    let max = usize::from(max);
    prop_oneof![
        3 => 0..=3usize,
        1 => Just(max - 1),
        1 => Just(max),
        1 => Just(max + 1),
    ]
}

fn headers_of<S: Strategy<Value = Header> + Clone + 'static>(
    header: S,
    max: u16,
) -> BoxedStrategy<Vec<Header>> {
    header_count(max)
        .prop_flat_map(move |count| prop::collection::vec(header.clone(), count))
        .boxed()
}

/// an 8-bit start and stop, below `limit`
fn range(limit: usize) -> impl Strategy<Value = (u8, u8)> {
    let limit = u8::try_from(limit - 1).unwrap();
    (0..=limit, 0..=limit).prop_map(|(a, b)| (a.min(b), a.max(b)))
}

fn class() -> impl Strategy<Value = Header> + Clone {
    (1..=3u8).prop_map(Header::Class)
}

fn counter_header() -> impl Strategy<Value = Header> + Clone {
    prop_oneof![
        Just(Header::AllCounters),
        range(COUNTERS).prop_map(|(start, stop)| Header::CounterRange(start, stop)),
    ]
}

/// `first`, then headers of `all` and ranges from 0 no wider than `widest`, which `range` makes,
/// that ask for `work` in all
fn with_work(
    first: Header,
    all: Header,
    range: fn(u8, u8) -> Header,
    widest: usize,
    work: usize,
) -> Vec<Header> {
    let mut left = work - first.work();
    let mut headers = vec![first];
    headers.extend(vec![all; left / WIDE]);
    left %= WIDE;
    while left > 0 {
        let width = left.min(widest);
        headers.push(range(0, u8::try_from(width - 1).unwrap()));
        left -= width;
    }
    headers
}

/// the work budget, or one more
fn at_or_over_budget() -> impl Strategy<Value = usize> {
    prop_oneof![Just(WORK_BUDGET), Just(WORK_BUDGET + 1)]
}

fn assign_class_headers(max: u16) -> BoxedStrategy<Vec<Header>> {
    let item = prop_oneof![
        Just(Header::AllBinary),
        range(BINARIES).prop_map(|(start, stop)| Header::BinaryRange(start, stop)),
        (0..=3u8).prop_map(Header::Class),
    ];
    let work = prop_oneof![
        1 => Just(WORK_BUDGET - 1),
        4 => at_or_over_budget(),
    ];
    prop_oneof![
        // a class, then assignments
        2 => ((0..=3u8), headers_of(item.clone(), max)).prop_map(|(class, rest)| {
            [vec![Header::Class(class)], rest].concat()
        }),
        // a class marker, which costs what any header of all objects does, then assignments of one
        // less than the budget allows, as much, or one more
        5 => ((0..=3u8), work).prop_map(|(class, work)| {
            with_work(Header::Class(class), Header::AllBinary, Header::BinaryRange, BINARIES, work)
        }),
        // perhaps no class first, or no headers
        1 => prop::collection::vec(item, 0..=2),
    ]
    .boxed()
}

/// the headers of an ENABLE or DISABLE_UNSOLICITED: mostly the event's class or another, and a
/// header they refuse
fn unsolicited_headers(setup: Setup) -> BoxedStrategy<Vec<Header>> {
    headers_of(
        prop_oneof![
            3 => Just(Header::Class(setup.class)),
            2 => class(),
            1 => Just(Header::AllBinary),
        ],
        setup.max_headers,
    )
}

/// a request of no headers, one or one more than the maximum
fn few_or_too_many(header: Header, max: u16) -> impl Strategy<Value = Vec<Header>> {
    prop_oneof![
        2 => Just(Vec::new()),
        2 => Just(vec![header]),
        1 => Just(vec![header; usize::from(max) + 1]),
    ]
}

fn supported(setup: Setup) -> BoxedStrategy<(FunctionCode, Vec<Header>)> {
    let max = setup.max_headers;
    let write = headers_of(
        prop_oneof![
            Just(Header::ClearRestart),
            Just(Header::Time),
            Just(Header::BinaryValue)
        ],
        max,
    );
    let freeze = || {
        headers_of(
            prop_oneof![
                6 => counter_header(),
                1 => Just(Header::AllCounterEvents),
            ],
            max,
        )
    };
    let freeze_at_time = prop_oneof![
        1 => headers_of(
            prop_oneof![Just(Header::FreezeTime), Just(Header::AllCounters)],
            max,
        ),
        // a schedule, which costs what a header of all counters does, then as much as the budget
        // or one more
        2 => at_or_over_budget().prop_map(|work| {
            with_work(Header::FreezeTime, Header::AllCounters, Header::CounterRange, COUNTERS, work)
        }),
    ];
    // as much as the budget or one more, or the budget and a header of counter events, which
    // can't be frozen but costs its shape
    let freeze_at_budget = || {
        prop_oneof![
            2 => at_or_over_budget().prop_map(|work| {
                with_work(
                    Header::AllCounters,
                    Header::AllCounters,
                    Header::CounterRange,
                    COUNTERS,
                    work,
                )
            }),
            1 => Just([vec![Header::AllCounters; 16], vec![Header::AllCounterEvents]].concat()),
        ]
    };
    let controls = prop_oneof![
        2 => prop::collection::vec(
            prop_oneof![4 => Just(Header::Control), 1 => Just(Header::BinaryValue)],
            1..=2,
        ),
        1 => Just(vec![Header::Control; usize::from(max)]),
        2 => Just(vec![Header::Control; usize::from(max) + 1]),
    ];
    prop_oneof![
        1 => write.prop_map(|h| (FunctionCode::Write, h)),
        2 => controls.prop_map(|h| (FunctionCode::DirectOperateNoResponse, h)),
        1 => freeze().prop_map(|h| (FunctionCode::ImmediateFreezeNoResponse, h)),
        1 => freeze().prop_map(|h| (FunctionCode::FreezeClearNoResponse, h)),
        1 => freeze_at_budget().prop_map(|h| (FunctionCode::ImmediateFreezeNoResponse, h)),
        1 => freeze_at_budget().prop_map(|h| (FunctionCode::FreezeClearNoResponse, h)),
        2 => freeze_at_time.prop_map(|h| (FunctionCode::FreezeAtTimeNoResponse, h)),
        1 => few_or_too_many(Header::Class(1), max)
            .prop_map(|h| (FunctionCode::RecordCurrentTime, h)),
        2 => unsolicited_headers(setup).prop_map(|h| (FunctionCode::EnableUnsolicited, h)),
        2 => unsolicited_headers(setup).prop_map(|h| (FunctionCode::DisableUnsolicited, h)),
        4 => assign_class_headers(max).prop_map(|h| (FunctionCode::AssignClass, h)),
    ]
    .boxed()
}

/// functions processed only when sent directly, with headers each of them takes, among them the
/// neighbors of the freezes processed in a broadcast
fn unsupported(setup: Setup) -> BoxedStrategy<(FunctionCode, Vec<Header>)> {
    let max = setup.max_headers;
    let classes = headers_of(class(), max);
    let counters = || headers_of(counter_header(), max);
    prop_oneof![
        1 => classes.prop_map(|h| (FunctionCode::Read, h)),
        1 => Just((FunctionCode::DelayMeasure, Vec::new())),
        1 => Just((FunctionCode::ColdRestart, Vec::new())),
        1 => counters().prop_map(|h| (FunctionCode::ImmediateFreeze, h)),
        2 => counters().prop_map(|h| (FunctionCode::FreezeClear, h)),
        2 => counters().prop_map(|h| (
            FunctionCode::FreezeAtTime,
            [vec![Header::FreezeTime], h].concat()
        )),
        1 => prop::collection::vec(Just(Header::Control), 1..=2)
            .prop_map(|h| (FunctionCode::DirectOperate, h)),
    ]
    .boxed()
}

fn request(setup: Setup) -> impl Strategy<Value = Request> {
    let known = |s: BoxedStrategy<(FunctionCode, Vec<Header>)>| {
        s.prop_map(|(function, headers)| (Code::Known(function), headers))
    };
    request_of(
        prop_oneof![
            8 => known(supported(setup)),
            3 => known(unsupported(setup)),
            // ACTIVATE_CONFIG, AUTHENTICATE_REQ and an undefined code
            1 => prop_oneof![Just(0x1F), Just(0x20), Just(UNKNOWN_CODE)]
                .prop_map(|code| (Code::Unknown(code), Vec::new())),
        ]
        .boxed(),
    )
}

/// a DISABLE_UNSOLICITED that's processed, refused for a header it doesn't take, over the header
/// maximum, of another class, or any other
fn disable(setup: Setup) -> impl Strategy<Value = Request> {
    let class = Header::Class(setup.class);
    request_of(
        prop_oneof![
            1 => Just(vec![class]),
            1 => Just(vec![Header::AllBinary, class]),
            1 => Just(vec![class; usize::from(setup.max_headers) + 1]),
            2 => Just(vec![Header::Class(setup.other_class())]),
            1 => unsolicited_headers(setup),
        ]
        .prop_map(|headers| (Code::Known(FunctionCode::DisableUnsolicited), headers))
        .boxed(),
    )
}

/// a request of a code and headers from `body`, with any sequence number, and sometimes a last
/// header cut short
fn request_of(body: BoxedStrategy<(Code, Vec<Header>)>) -> impl Strategy<Value = Request> {
    (0..16u8, body, prop::bool::weighted(0.15))
        .prop_map(|(seq, (code, headers), cut_short)| Request {
            seq,
            code,
            headers,
            cut_short,
        })
        // the transport accepts a broadcast only in a single segment
        .prop_filter("fits one frame", |request| {
            request.bytes().len() <= MAX_BROADCAST_BYTES
        })
}

fn broadcast_mode() -> impl Strategy<Value = BroadcastConfirmMode> {
    prop_oneof![
        1 => Just(BroadcastConfirmMode::NotRequired),
        1 => Just(BroadcastConfirmMode::Optional),
        2 => Just(BroadcastConfirmMode::Mandatory),
    ]
}

/// The steps that bring a case to its situation
fn situation(setup: Setup) -> BoxedStrategy<Vec<Op>> {
    if setup.unsolicited {
        prop_oneof![
            // the null response's confirm wait
            1 => Just(vec![]),
            1 => Just(vec![Op::Read]),
            // idle
            1 => Just(vec![CONFIRM_NULL]),
            1 => Just(vec![CONFIRM_NULL, Op::Update]),
            // a READ's confirm wait
            2 => Just(vec![CONFIRM_NULL, Op::Update, Op::Read]),
            // the event's unsolicited confirm wait
            3 => Just(vec![CONFIRM_NULL, Op::Enable, Op::Update]),
            3 => Just(vec![CONFIRM_NULL, Op::Enable, Op::Update, Op::Read]),
        ]
        .boxed()
    } else {
        prop_oneof![
            1 => Just(vec![]),
            1 => Just(vec![Op::Update]),
            2 => Just(vec![Op::Update, Op::Read]),
        ]
        .boxed()
    }
}

fn broadcast_op(setup: Setup) -> impl Strategy<Value = Op> {
    (broadcast_mode(), request(setup)).prop_map(|(mode, request)| Op::Broadcast(mode, request))
}

/// the confirm awaited, of either kind
fn awaited_confirm() -> impl Strategy<Value = Op> {
    any::<bool>().prop_map(|uns| Op::Confirm { uns, stale: false })
}

fn single_step(setup: Setup) -> impl Strategy<Value = Vec<Step>> {
    prop_oneof![
        6 => broadcast_op(setup).prop_map(|op| vec![Step::Op(op)]),
        1 => Just(vec![Step::Repeat]),
        1 => Just(vec![Step::Op(Op::Read)]),
        2 => (any::<bool>(), prop::bool::weighted(0.3))
            .prop_map(|(uns, stale)| vec![Step::Op(Op::Confirm { uns, stale })]),
        2 => Just(vec![Step::Op(Op::Advance)]),
        2 => Just(vec![Step::Op(Op::Pause)]),
    ]
}

/// What follows a READ that may be deferred: a broadcast READ, another READ, a broadcast of an
/// unknown code, one over the header maximum, one whose objects don't parse, or a
/// DISABLE_UNSOLICITED of another class
fn after_deferral(setup: Setup) -> impl Strategy<Value = Op> {
    let max = usize::from(setup.max_headers);
    let classes = vec![Header::Class(1), Header::Class(2), Header::Class(3)];
    let malformed = Request {
        cut_short: true,
        ..Request::new(FunctionCode::RecordCurrentTime, Vec::new())
    };
    let requests = vec![
        Request::new(FunctionCode::Read, classes),
        Request::unknown(),
        Request::new(
            FunctionCode::RecordCurrentTime,
            vec![Header::Class(1); max + 1],
        ),
        malformed,
        Request::new(
            FunctionCode::DisableUnsolicited,
            vec![Header::Class(setup.other_class())],
        ),
    ];
    prop_oneof![
        1 => Just(Op::Read),
        5 => (broadcast_mode(), prop::sample::select(requests))
            .prop_map(|(mode, request)| Op::Broadcast(mode, request)),
    ]
}

/// Runs of steps that reach what single steps rarely do
/// A broadcast part way through a wait, often a DISABLE_UNSOLICITED, which stops the retries
/// only if it runs, then the wait's timeout; or a READ, deferred in the unsolicited confirm wait,
/// what does or doesn't discard it, and the end of the wait
fn run_in_a_wait(setup: Setup) -> impl Strategy<Value = Vec<Op>> {
    let end = prop_oneof![Just(Op::Advance), Just(CONFIRM_NULL)];
    prop_oneof![
        2 => broadcast_op(setup).prop_map(|op| vec![Op::Pause, op, Op::Advance]),
        3 => (broadcast_mode(), disable(setup))
            .prop_map(|(mode, request)| vec![Op::Pause, Op::Broadcast(mode, request), Op::Advance]),
        3 => (after_deferral(setup), end).prop_map(|(op, end)| vec![Op::Read, op, end]),
    ]
}

fn run_of_steps(setup: Setup) -> impl Strategy<Value = Vec<Op>> {
    prop_oneof![
        8 => run_in_a_wait(setup),
        2 => (broadcast_op(setup), awaited_confirm()).prop_map(|(op, confirm)| vec![op, confirm]),
        1 => (broadcast_op(setup), broadcast_op(setup), awaited_confirm()).prop_map(
            |(first, second, confirm)| vec![first, Op::Advance, second, confirm]
        ),
        1 => any::<bool>().prop_map(newer_broadcast_history),
    ]
}

fn steps(setup: Setup) -> impl Strategy<Value = Vec<Step>> {
    prop_oneof![
        1 => single_step(setup),
        1 => run_of_steps(setup).prop_map(|ops| ops.into_iter().map(Step::Op).collect()),
    ]
}

fn case() -> impl Strategy<Value = (Setup, Vec<Step>)> {
    setup().prop_flat_map(|setup| {
        (
            Just(setup),
            situation(setup),
            // in half the cases, a run in the situation's wait, while it lasts
            prop::option::of(run_in_a_wait(setup)),
            prop::collection::vec(steps(setup), 2..=8),
        )
            .prop_map(|(setup, situation, lead, steps)| {
                let mut all: Vec<Step> = situation.into_iter().map(Step::Op).collect();
                all.extend(lead.into_iter().flatten().map(Step::Op));
                all.extend(steps.into_iter().flatten());
                // the answers that show what's left: the retries, and the IIN1.0 before and after
                // the confirms of the responses that reported it
                all.extend(
                    [
                        Op::Advance,
                        Op::Advance,
                        Op::Read,
                        CONFIRM_NULL,
                        CONFIRM_SOLICITED,
                        Op::Read,
                    ]
                    .map(Step::Op),
                );
                (setup, all)
            })
    })
}

proptest! {
    #![proptest_config(crate::util::test_support::proptest_config(64))]

    #[test]
    fn broadcasts_follow_the_decision_table_and_the_wait_model((setup, steps) in case()) {
        check_model(setup, &steps);
    }
}
