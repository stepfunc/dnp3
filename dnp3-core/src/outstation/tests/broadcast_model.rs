// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Broadcasts against a decision table for what each reports and does, and a small model of the
//! confirm waits, the unsolicited retries and the deferred READ they meet
//!
//! The claim: for every request sent to each of the three broadcast addresses, the outstation
//! - reports the `BroadcastAction` the decision table gives: with broadcasts disabled by
//!   configuration, object headers that don't parse, a function it doesn't process in a broadcast,
//!   or a request over the work budget (more object headers than `max_non_read_headers`, or more
//!   static records than the budget allows), the matching rejection; otherwise what a direct copy
//!   of the request would be told by its IIN2 (IIN2.0 an unsupported function, IIN2.1 or IIN2.2
//!   refused, nothing processed). A single fault gets its exact action. When several rejections
//!   apply, no protocol rule or documented contract says which one wins, so any of them is
//!   accepted;
//! - runs only what it processed or refused: the callbacks of each header a direct copy would run
//!   (time and restart IIN writes, freezes, controls, class assignments), in order, before
//!   `on_broadcast`, the restart IIN cleared and the unsolicited classes enabled or disabled. A
//!   rejected broadcast runs nothing. A function code the outstation doesn't know calls nothing;
//! - never answers it, and sets IIN1.0 for it whether or not it's processed (IEEE 1815-2012
//!   4.5.1). IIN1.0 ends with the first response that carries it, unless the broadcast requires a
//!   confirm (Table 4-13; the optional-confirm address is taken as the one that doesn't). Then
//!   every solicited response asks for a confirm, and IIN1.0 ends when the master confirms a
//!   response that carried it for that broadcast;
//! - handles a broadcast with a known function as a request that gets no response: it ends the
//!   solicited confirm wait, returning its events, discards a READ deferred in the unsolicited
//!   confirm wait, and leaves that wait's deadline and retries alone, except that a
//!   DISABLE_UNSOLICITED the outstation processed or refused stops the retries (TB2015-002a rule
//!   15). An unknown function code leaves the phase alone.
//!
//! The oracle is independent of the outstation. The decision table and the per-header effects are
//! written out from the rules above, and the expected actions built directly. The model of the
//! session keeps one event (binary input 0, class 1) by state, the confirm wait with its sequence
//! number and deadline, the broadcast each response reported, the unsolicited retries left, the
//! deferred READ, the unsolicited state and the enabled classes, and from those predicts every
//! response the outstation sends, byte for byte with its send time, and every callback, in order.
//! Response headers and some request bytes come from the harness builders, which are test code.
//!
//! Each case begins in one of these situations: the null unsolicited response's confirm wait, with
//! or without a deferred READ; idle, with or without the event; the solicited confirm wait of a
//! READ that carried the event; and the unsolicited confirm wait of a response that carried it,
//! with or without a deferred READ. Without unsolicited support it begins idle or in the READ's
//! wait. Then 2 to 8 steps, mostly broadcasts, and repeats of the last one, READs, confirms (the
//! one awaited or the one before it, of either kind), advances to the next deadline and pauses
//! halfway to it. Some steps are runs: a pause, a broadcast (often a DISABLE_UNSOLICITED) and an
//! advance to the deadline, where a wait the broadcast restarted or whose retries it changed would
//! show; a broadcast and the confirm awaited; and a broadcast, an advance, which can send a
//! response that reports it, another broadcast and the confirm awaited, which doesn't end the
//! second's IIN1.0. Two advances, a READ, the confirms awaited of both kinds and another READ end
//! the case, whose answers show the retries left and the IIN1.0 before and after its confirm. The
//! setup varies whether broadcasts are processed, unsolicited support, the application's
//! ASSIGN_CLASS support, the unsolicited retries (0, 1, 2 or unlimited) and `max_non_read_headers`
//! (1 to 3, or 17 to 19 around the headers of an ASSIGN_CLASS at the work budget). Broadcasts are
//! mostly of the functions processed in a broadcast, each with headers a direct copy accepts or
//! refuses, and a header count that's often the maximum or one either side of it; an ASSIGN_CLASS
//! often names one record less than the work budget allows, as many or one more (256 binary inputs,
//! 256 records in an all-objects header, against the minimum allowance of 4096). Some are of
//! functions processed only when sent directly, some of codes the outstation doesn't know, and some
//! have a last object header cut short, which overlaps with the other rejections. A broadcast fits
//! one frame, the only one the transport accepts, so the default maximum of 128 headers is out of
//! reach.
//!
//! Not modelled: invalid request fragments and CONFIRMs to a broadcast address, broadcasts on a
//! channel of several outstations, events after the first, and the class of later events an
//! ASSIGN_CLASS sets (`broadcast.rs` pins those); direct requests other than READ and the
//! ENABLE_UNSOLICITED of class 1 that starts some cases, so no solicited response asks for a
//! confirm during the unsolicited confirm wait (`session_model.rs` covers that).

#![expect(
    clippy::arithmetic_side_effects,
    reason = "the model adds durations, sequence numbers modulo 16 and record counts"
)]

use core::time::Duration;

use proptest::prelude::*;

use crate::app::{FreezeInterval, FunctionCode, Period, Timestamp};
use crate::link::header::BroadcastConfirmMode;
use crate::outstation::database::{Add, CounterConfig, Database, EventClass};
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
/// binary inputs 0 to 255, in class 1
const BINARIES: usize = 256;
/// counters 0 to 15, in no class
const COUNTERS: usize = 16;
/// The static records one request may name: the minimum, since 8 per installed point and attribute
/// set is less for this database
const RECORD_ALLOWANCE: usize = 4096;
/// the most application bytes a single transport segment carries, which a broadcast must fit
const MAX_BROADCAST_BYTES: usize = 249;
/// the time a g50v1 header writes
const TIME: u64 = 0x0177_DA0E_24C0;
/// the start time of a g50v2 header
const FREEZE_START: u64 = 0xFF;
/// the interval of a g50v2 header, in milliseconds
const FREEZE_INTERVAL: u32 = 0xDDCC_BBAA;

#[derive(Copy, Clone, Debug)]
struct Setup {
    /// broadcast requests are processed
    broadcast: bool,
    /// unsolicited responses are supported
    unsolicited: bool,
    /// the application supports ASSIGN_CLASS
    assign_class: bool,
    max_headers: u16,
    max_retries: Option<usize>,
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
            Self::Time => {
                let mut bytes = vec![50, 1, 0x07, 1];
                bytes.extend_from_slice(&TIME.to_le_bytes()[..6]);
                bytes
            }
            Self::BinaryValue => vec![1, 1, 0x00, 0, 0, 0x00],
            Self::AllCounters => vec![20, 0, 0x06],
            Self::CounterRange(start, stop) => vec![20, 0, 0x00, start, stop],
            Self::AllCounterEvents => vec![22, 0, 0x06],
            Self::FreezeTime => {
                let mut bytes = vec![50, 2, 0x07, 1];
                bytes.extend_from_slice(&FREEZE_START.to_le_bytes()[..6]);
                bytes.extend_from_slice(&FREEZE_INTERVAL.to_le_bytes());
                bytes
            }
            Self::Class(class) => vec![60, class + 1, 0x06],
            Self::AllBinary => vec![1, 0, 0x06],
            Self::BinaryRange(start, stop) => vec![1, 0, 0x00, start, stop],
            Self::Control => g41v2_object(7, status::SUCCESS).to_vec(),
        }
    }

    /// The static records the header names in a request of `function`: the points of a freeze or
    /// an assignment, all installed in this database
    fn records(self, function: FunctionCode) -> usize {
        let freeze = matches!(
            function,
            FunctionCode::ImmediateFreeze
                | FunctionCode::ImmediateFreezeNoResponse
                | FunctionCode::FreezeClearNoResponse
                | FunctionCode::FreezeAtTimeNoResponse
        );
        let assign = function == FunctionCode::AssignClass;
        match self {
            Self::AllCounters if freeze => COUNTERS,
            Self::CounterRange(start, stop) if freeze => usize::from(stop - start) + 1,
            Self::AllBinary if assign => BINARIES,
            Self::BinaryRange(start, stop) if assign => usize::from(stop - start) + 1,
            _ => 0,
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

#[derive(Clone, Debug)]
enum Op {
    Broadcast(BroadcastConfirmMode, Request),
    /// the last broadcast again, to the same address
    Repeat,
    /// a READ of class 1 with the next sequence number
    Read,
    /// ENABLE_UNSOLICITED of class 1, one header, with the next sequence number, only in idle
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

/// What a broadcast reported, by its function and each action the table allows
#[derive(Clone, Debug, PartialEq)]
enum Expected {
    Callback(Event),
    Broadcast(FunctionCode, Vec<BroadcastAction>),
}

/// The one event, binary input 0's in class 1
#[derive(Copy, Clone, Debug, PartialEq)]
enum EventState {
    Absent,
    /// in the buffer, not in a response awaiting a confirm
    Unwritten,
    /// in a solicited response awaiting a confirm
    Solicited,
    /// in an unsolicited response awaiting a confirm
    Unsolicited,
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
        null: bool,
        /// retries left, if limited
        retries: Option<usize>,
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
    last_broadcast: Option<(BroadcastConfirmMode, Request)>,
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
            last_broadcast: None,
            responses: Vec::new(),
            callbacks: Vec::new(),
        };
        // the outstation starts idle
        model.idle_poll();
        model
    }

    /// Resolve `op` to what the test sends, if anything
    fn resolve(&self, op: &Op) -> Option<Op> {
        match op {
            Op::Repeat => self
                .last_broadcast
                .clone()
                .map(|(mode, request)| Op::Broadcast(mode, request)),
            op => Some(op.clone()),
        }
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

    /// Half the time to the next deadline, or `QUIET` if there's none
    fn pause(&self) -> Duration {
        self.next_deadline()
            .map_or(QUIET, |deadline| (deadline - self.now) / 2)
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

    fn apply(&mut self, op: &Op) {
        match op {
            Op::Broadcast(mode, request) => {
                self.last_broadcast = Some((*mode, request.clone()));
                self.broadcast(*mode, request);
            }
            Op::Repeat => panic!("resolved to the broadcast it repeats"),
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
                self.callbacks
                    .push(Expected::Callback(Event::SolicitedConfirmWaitNewRequest));
                self.reset_database();
                self.phase = Phase::Idle;
                self.process(function, request);
                self.idle_poll();
            }
            Phase::Unsolicited { .. } => {
                // any request other than a READ discards the deferred READ
                self.deferred = None;
                let ran = self.process(function, request);
                if let Phase::Unsolicited { retries, .. } = &mut self.phase {
                    if function == FunctionCode::DisableUnsolicited && ran {
                        *retries = Some(0);
                    }
                }
            }
            Phase::Idle => {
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
        let action = self.run(function, &request.headers);
        self.callbacks
            .push(Expected::Broadcast(function, vec![action]));
        matches!(
            action,
            BroadcastAction::Processed | BroadcastAction::Refused
        )
    }

    /// Every rejection that applies to `request` before anything in it runs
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
        let mut rejections = Vec::new();
        if !self.setup.broadcast {
            rejections.push(BroadcastAction::IgnoredByConfiguration);
        }
        if request.cut_short {
            rejections.push(BroadcastAction::BadObjectHeaders);
        }
        if !processed_in_broadcast {
            rejections.push(BroadcastAction::UnsupportedFunction(function));
        }
        // headers that don't parse aren't priced
        if !request.cut_short {
            // a READ's headers don't count toward the maximum
            let headers = function != FunctionCode::Read
                && request.headers.len() > usize::from(self.setup.max_headers);
            let records = request
                .headers
                .iter()
                .fold(0, |total, header| total + header.records(function));
            if headers || records > RECORD_ALLOWANCE {
                rejections.push(BroadcastAction::OverBudget);
            }
        }
        rejections
    }

    /// Run `headers` of `function`, a function processed in a broadcast, as a direct copy would,
    /// returning the action that copy's IIN2 gives
    fn run(&mut self, function: FunctionCode, headers: &[Header]) -> BroadcastAction {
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
                            self.callback(Event::WriteAbsoluteTime(Timestamp::new(TIME)))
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
                if !self.setup.unsolicited {
                    return BroadcastAction::UnsupportedFunction(function);
                }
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
                if !self.setup.assign_class {
                    return BroadcastAction::UnsupportedFunction(function);
                }
                // nothing runs unless a class comes first and every header assigns installed
                // binary inputs or names a class
                if !matches!(headers.first(), Some(Header::Class(_))) {
                    return BroadcastAction::Refused;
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
                    return BroadcastAction::Refused;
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
        if refused {
            BroadcastAction::Refused
        } else {
            BroadcastAction::Processed
        }
    }

    fn callback(&mut self, event: Event) {
        self.callbacks.push(Expected::Callback(event));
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
                self.respond_to_read(seq);
                self.idle_poll();
            }
            Phase::Solicited { .. } => {
                self.callback(Event::SolicitedConfirmWaitNewRequest);
                self.reset_database();
                self.phase = Phase::Idle;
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
        self.classes[0] = true;
        let (iin1, reported) = self.iin1();
        self.solicited(
            seq,
            reported,
            solicited(seq, reported.is_some(), iin1, 0).to_vec(),
        );
        self.idle_poll();
    }

    fn confirm(&mut self, uns: bool, seq: u8) {
        match self.phase {
            Phase::Idle => {}
            Phase::Solicited {
                seq: expected,
                reported,
                ..
            } => {
                if uns {
                    self.callback(Event::UnexpectedConfirm(true, seq));
                } else if seq != expected {
                    self.callback(Event::WrongSolicitedConfirmSeq(expected, seq));
                } else {
                    self.callback(Event::SolicitedConfirmReceived(seq));
                    self.confirmed(reported);
                    self.clear_written_events();
                    self.phase = Phase::Idle;
                    self.idle_poll();
                }
            }
            Phase::Unsolicited {
                seq: expected,
                reported,
                null,
                ..
            } => {
                // no solicited response asked for a confirm during the wait
                if !uns || seq != expected {
                    return;
                }
                self.confirmed(reported);
                self.callback(Event::UnsolicitedConfirmReceived(seq));
                if null {
                    self.unsolicited = Unsolicited::Ready;
                } else {
                    self.clear_written_events();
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

    fn clear_written_events(&mut self) {
        self.callback(Event::BeginConfirm);
        if matches!(self.event, EventState::Solicited | EventState::Unsolicited) {
            self.event = EventState::Absent;
            self.callback(Event::Cleared(0));
        }
        self.callback(Event::EndConfirm(empty_buffer_state()));
    }

    /// a timeout or a new request returns the written event to the buffer
    fn reset_database(&mut self) {
        if matches!(self.event, EventState::Solicited | EventState::Unsolicited) {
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
                seq, null: true, ..
            } => {
                self.callback(Event::UnsolicitedConfirmTimeout(seq, false));
                self.unsolicited = Unsolicited::NullRequired;
                self.phase = Phase::Idle;
                self.idle_poll();
            }
            Phase::Unsolicited {
                seq,
                reported,
                null: false,
                mut retries,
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
                        null: false,
                        retries,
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

    /// What an idle outstation sends: a deferred READ's answer, the null unsolicited response, or
    /// an unsolicited response with the event, in that order
    fn idle_poll(&mut self) {
        while self.phase == Phase::Idle {
            if let Some(seq) = self.deferred.take() {
                self.respond_to_read(seq);
                continue;
            }
            match self.unsolicited {
                Unsolicited::Disabled => return,
                Unsolicited::NullRequired => {
                    self.send_unsolicited(true);
                    return;
                }
                Unsolicited::RetryDelay(deadline) if self.now < deadline => return,
                Unsolicited::RetryDelay(_) | Unsolicited::Ready => {
                    self.unsolicited = Unsolicited::Ready;
                    if self.classes[0] && self.event == EventState::Unwritten {
                        self.send_unsolicited(false);
                    }
                    return;
                }
            }
        }
    }

    /// IIN1 of a response built now, which carries IIN1.0 while a broadcast is pending, and the
    /// broadcast it reports if that requires a confirm, which a solicited response asks for
    fn iin1(&mut self) -> (u8, Option<u64>) {
        let mut iin1 = if self.restart { iin1::RESTART } else { 0 };
        if self.event == EventState::Unwritten {
            iin1 |= iin1::CLASS_1;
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
            self.event = EventState::Solicited;
        }
        let (iin1, reported) = self.iin1();
        let con = carries || reported.is_some();
        let mut bytes = solicited(seq, con, iin1, 0).to_vec();
        if carries {
            bytes.extend(g2v1_events(0..1));
        }
        self.solicited(seq, reported, bytes);
        if !con {
            self.phase = Phase::Idle;
        }
    }

    /// Send the solicited response `bytes` with `seq`, which waits for a confirm if it asked for
    /// one
    fn solicited(&mut self, seq: u8, reported: Option<u64>, bytes: Vec<u8>) {
        let con = bytes[0] & 0x20 != 0;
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
            self.event = EventState::Unsolicited;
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
            null,
            retries: self.setup.max_retries,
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
    config.confirm_timeout = Period::from_secs(CONFIRM_SECS);
    config.unsolicited_retry_delay = Period::from_secs(RETRY_SECS);
    without_keep_alive(config)
}

fn add_points(db: &mut Database) {
    add_binaries(db, u16::try_from(BINARIES).unwrap(), 0);
    for index in 0..u16::try_from(COUNTERS).unwrap() {
        db.add(index, None, CounterConfig::default());
    }
}

/// Send `op`, and check what the outstation sent and called against the model
fn step(harness: &mut CoreHarness, model: &mut Model, op: &Op, context: &str) {
    match op {
        Op::Broadcast(mode, request) => harness.send_broadcast(*mode, &request.bytes()),
        Op::Repeat => panic!("resolved to the broadcast it repeats"),
        Op::Read => harness.send_and_process(&read_class_1(model.request_seq)),
        Op::Enable => {
            harness.send_and_process(&enable_unsolicited(model.request_seq, [true, false, false]));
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
    assert_eq!(
        callbacks.len(),
        expected.len(),
        "{context}: {callbacks:?} {expected:?}"
    );
    for (callback, expected) in callbacks.iter().zip(&expected) {
        match expected {
            Expected::Callback(event) => assert_eq!(callback, event, "{context}"),
            Expected::Broadcast(function, actions) => match callback {
                Event::BroadcastReceived(received, action) if received == function => {
                    assert!(
                        actions.contains(action),
                        "{context}: {action:?} isn't one of {actions:?}"
                    );
                }
                callback => panic!("{context}: expected {expected:?}, got {callback:?}"),
            },
        }
    }

    assert_eq!(harness.elapsed(), model.now, "{context}: clock");
}

fn check_model(setup: Setup, ops: Vec<Op>) {
    let mut outstation = TestOutstation::with_application(config(setup), |data| {
        data.support_assign_class = setup.assign_class;
    });
    let mut harness = outstation.begin();
    let mut model = Model::new(setup);
    check(&mut harness, &mut model, "start");
    harness.transaction(add_points);

    for (index, op) in ops.iter().enumerate() {
        if let Some(op) = model.resolve(op) {
            let context = format!("op {index}: {op:?}");
            step(&mut harness, &mut model, &op, &context);
        }
    }
}

// ---------- generators ----------

fn setup() -> impl Strategy<Value = Setup> {
    (
        prop::bool::weighted(0.75),
        prop::bool::weighted(0.85),
        prop::bool::weighted(0.8),
        prop_oneof![1 => 1..=3u16, 3 => 17..=19u16],
        // mostly with retries left, which a broadcast in the wait could change
        prop_oneof![
            1 => Just(Some(0)),
            2 => Just(Some(1)),
            1 => Just(Some(2)),
            2 => Just(None),
        ],
    )
        .prop_map(
            |(broadcast, unsolicited, assign_class, max_headers, max_retries)| Setup {
                broadcast,
                unsolicited,
                assign_class,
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

fn class() -> impl Strategy<Value = Header> {
    (1..=3u8).prop_map(Header::Class)
}

/// An ASSIGN_CLASS whose class header is followed by points naming `records` of the work
/// budget's static records, all objects headers and a range for what's left
fn assign_records(class: u8, records: usize) -> Vec<Header> {
    let mut headers = vec![Header::Class(class)];
    headers.extend(vec![Header::AllBinary; records / BINARIES]);
    let left = records % BINARIES;
    if left > 0 {
        headers.push(Header::BinaryRange(0, u8::try_from(left - 1).unwrap()));
    }
    headers
}

fn assign_class_headers(max: u16) -> BoxedStrategy<Vec<Header>> {
    let item = prop_oneof![
        Just(Header::AllBinary),
        range(BINARIES).prop_map(|(start, stop)| Header::BinaryRange(start, stop)),
        (0..=3u8).prop_map(Header::Class),
    ];
    prop_oneof![
        // a class, then assignments
        2 => ((0..=3u8), headers_of(item.clone(), max)).prop_map(|(class, rest)| {
            let mut headers = vec![Header::Class(class)];
            headers.extend(rest);
            headers
        }),
        // one record less than the budget allows, as many, or one more
        3 => ((0..=3u8), prop_oneof![
            1 => Just(RECORD_ALLOWANCE - 1),
            2 => Just(RECORD_ALLOWANCE),
            2 => Just(RECORD_ALLOWANCE + 1),
        ])
            .prop_map(|(class, records)| assign_records(class, records)),
        // perhaps no class first, or no headers
        1 => prop::collection::vec(item, 0..=2),
    ]
    .boxed()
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
                3 => Just(Header::AllCounters),
                3 => range(COUNTERS).prop_map(|(start, stop)| Header::CounterRange(start, stop)),
                1 => Just(Header::AllCounterEvents),
            ],
            max,
        )
    };
    let freeze_at_time = headers_of(
        prop_oneof![Just(Header::FreezeTime), Just(Header::AllCounters)],
        max,
    );
    let controls = prop::collection::vec(
        prop_oneof![4 => Just(Header::Control), 1 => Just(Header::BinaryValue)],
        1..=2,
    );
    let record_current_time = prop::collection::vec(class(), 0..=1);
    prop_oneof![
        1 => write.prop_map(|h| (FunctionCode::Write, h)),
        1 => controls.prop_map(|h| (FunctionCode::DirectOperateNoResponse, h)),
        1 => freeze().prop_map(|h| (FunctionCode::ImmediateFreezeNoResponse, h)),
        1 => freeze().prop_map(|h| (FunctionCode::FreezeClearNoResponse, h)),
        1 => freeze_at_time.prop_map(|h| (FunctionCode::FreezeAtTimeNoResponse, h)),
        1 => record_current_time.prop_map(|h| (FunctionCode::RecordCurrentTime, h)),
        1 => unsolicited_headers(max).prop_map(|h| (FunctionCode::EnableUnsolicited, h)),
        2 => unsolicited_headers(max).prop_map(|h| (FunctionCode::DisableUnsolicited, h)),
        4 => assign_class_headers(max).prop_map(|h| (FunctionCode::AssignClass, h)),
    ]
    .boxed()
}

/// functions processed only when sent directly, with headers any of them parses
fn unsupported(setup: Setup) -> impl Strategy<Value = (FunctionCode, Vec<Header>)> {
    (
        prop_oneof![
            Just(FunctionCode::Read),
            Just(FunctionCode::DelayMeasure),
            Just(FunctionCode::ColdRestart),
            Just(FunctionCode::ImmediateFreeze),
            Just(FunctionCode::DirectOperate),
        ],
        headers_of(
            prop_oneof![class(), Just(Header::AllCounters), Just(Header::AllBinary)],
            setup.max_headers,
        ),
    )
}

/// the headers of an ENABLE or DISABLE_UNSOLICITED: classes, and a header they refuse
fn unsolicited_headers(max: u16) -> BoxedStrategy<Vec<Header>> {
    headers_of(prop_oneof![4 => class(), 1 => Just(Header::AllBinary)], max)
}

fn request(setup: Setup) -> impl Strategy<Value = Request> {
    let known = |s: BoxedStrategy<(FunctionCode, Vec<Header>)>| {
        s.prop_map(|(function, headers)| (Code::Known(function), headers))
    };
    request_of(
        prop_oneof![
            8 => known(supported(setup)),
            2 => known(unsupported(setup).boxed()),
            // ACTIVATE_CONFIG, AUTHENTICATE_REQ and an undefined code
            1 => prop_oneof![Just(0x1F), Just(0x20), Just(0x70)]
                .prop_map(|code| (Code::Unknown(code), Vec::new())),
        ]
        .boxed(),
    )
}

/// a DISABLE_UNSOLICITED that's processed, refused for a header it doesn't take, over the header
/// maximum, or any other
fn disable(setup: Setup) -> impl Strategy<Value = Request> {
    let max = setup.max_headers;
    request_of(
        prop_oneof![
            Just(vec![Header::Class(1)]),
            Just(vec![Header::AllBinary, Header::Class(1)]),
            Just(vec![Header::Class(1); usize::from(max) + 1]),
            unsolicited_headers(max),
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
    const CONFIRM_NULL: Op = Op::Confirm {
        uns: true,
        stale: false,
    };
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

/// A step, or a run of them that reaches what single steps rarely do: a broadcast part way through
/// a wait and the wait's timeout, a broadcast and the confirm that may end its IIN1.0, and a
/// broadcast reported by a response that's sent at a timeout, then another broadcast before that
/// response's confirm, which doesn't end the IIN1.0 of the second
fn steps(setup: Setup) -> impl Strategy<Value = Vec<Op>> {
    prop_oneof![
        6 => broadcast_op(setup).prop_map(|op| vec![op]),
        1 => Just(vec![Op::Repeat]),
        1 => Just(vec![Op::Read]),
        2 => (any::<bool>(), prop::bool::weighted(0.3))
            .prop_map(|(uns, stale)| vec![Op::Confirm { uns, stale }]),
        2 => Just(vec![Op::Advance]),
        2 => Just(vec![Op::Pause]),
        // a broadcast part way through a wait, then its timeout
        2 => broadcast_op(setup).prop_map(|op| vec![Op::Pause, op, Op::Advance]),
        // the same with a DISABLE_UNSOLICITED, which stops the retries only if it runs
        2 => (broadcast_mode(), disable(setup))
            .prop_map(|(mode, request)| vec![Op::Pause, Op::Broadcast(mode, request), Op::Advance]),
        2 => (broadcast_op(setup), awaited_confirm()).prop_map(|(op, confirm)| vec![op, confirm]),
        1 => (broadcast_op(setup), broadcast_op(setup), awaited_confirm()).prop_map(
            |(first, second, confirm)| vec![first, Op::Advance, second, confirm]
        ),
    ]
}

fn case() -> impl Strategy<Value = (Setup, Vec<Op>)> {
    setup().prop_flat_map(|setup| {
        (
            Just(setup),
            situation(setup),
            prop::collection::vec(steps(setup), 2..=8),
        )
            .prop_map(|(setup, mut ops, steps)| {
                ops.extend(steps.into_iter().flatten());
                // the answers that show what's left: the retries, and the IIN1.0 before and after
                // the confirms of the responses that reported it
                ops.extend([
                    Op::Advance,
                    Op::Advance,
                    Op::Read,
                    Op::Confirm {
                        uns: true,
                        stale: false,
                    },
                    Op::Confirm {
                        uns: false,
                        stale: false,
                    },
                    Op::Read,
                ]);
                (setup, ops)
            })
    })
}

proptest! {
    #![proptest_config(crate::util::test_support::proptest_config(64))]

    #[test]
    fn broadcasts_follow_the_decision_table_and_the_wait_model((setup, ops) in case()) {
        check_model(setup, ops);
    }
}
