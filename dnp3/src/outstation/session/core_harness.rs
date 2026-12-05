// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A synchronous harness over [`OutstationCore`], driven only through its entry points
//!
//! The harness hands the core whole request fragments, as the transport would, and records what
//! the core transmits in order, collecting the frames of each response into its fragment. After
//! every step it polls the core until the core waits, so a test sees every response and callback a
//! step causes as soon as the step returns. A test examines each response before it sends the next
//! request, and everything the outstation sent and every callback it made before the harness
//! drops.
//!
//! Time is the mock application's test clock. It moves only when a test advances it, or when a
//! control callback with a delay advances it the way a slow application would use up time. The
//! harness reads it afresh for every call into the core, and polls the core only at the deadlines
//! the core returned, as a driver sleeping until each one would.
//!
//! A step fails when the core stops making progress: when it is polled more than
//! [`POLLS_PER_INSTANT`] times at one instant, not counting the polls for the frames after the
//! first of a response, which are bounded by the most frames a response of the configured sizes
//! needs; or when [`CoreHarness::advance`] polls it at a deadline and it returns one that isn't
//! later. It also fails when the core waits with a response partly sent, or when the end of a
//! transmission that `written` reports disagrees with the frame's FIN. The harness also bounds the
//! test's wall-clock time, for a call that never returns.

use std::collections::VecDeque;
use std::ops::Range;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::core::{Output, OutstationCore};
use crate::app::control::CommandStatus;
use crate::decode::{AppDecodeLevel, CoreDecodeLevel, LinkDecodeLevel, TransportDecodeLevel};
use crate::link::constant::MAX_APP_BYTES_PER_FRAME;
use crate::link::header::BroadcastConfirmMode;
use crate::link::test_data;
use crate::outstation::config::OutstationConfig;
use crate::outstation::database::{Database, DatabaseAccess, DatabaseConfig, DatabaseOwner};
use crate::outstation::tests::harness::{
    add_binary_event, confirm, default_database, empty_response, event_handlers, g2v1_events, iin1,
    null_unsolicited, unsolicited, unsolicited_confirm, ApplicationData, ControlStatuses, Event,
    EventReceiver, MockOutstationApplication, ENABLE_UNSOLICITED_SEQ_0,
};
use crate::outstation::BufferState;
use crate::phys::PhysAddr;
use crate::transport::{Fragment, FragmentAddr, FragmentInfo, TransportData};
use crate::util::clock::{MonotonicTime, Now};
use crate::util::div_ceil;
use crate::util::test_support::{poll_once, WallClockBound};

/// the decode level the core logs at: requests and responses in the most detail, frames not at all
const DECODE_LEVEL: CoreDecodeLevel = CoreDecodeLevel {
    application: AppDecodeLevel::ObjectValues,
    transport: TransportDecodeLevel::Nothing,
    link: LinkDecodeLevel::Nothing,
};

/// How many times a step may poll the core, or its input future, at one instant of the test clock
///
/// The core is polled a few times at an instant for each response it sends there, so a core that
/// keeps asking to be polled without waiting for input or time uses this up quickly.
const POLLS_PER_INSTANT: usize = 64;

/// What the outstation transmitted
#[derive(Debug, PartialEq)]
pub(crate) enum Sent {
    Fragment(Vec<u8>),
    LinkStatusRequest,
}

/// An outstation core with the mock application, its database and its test clock
pub(crate) struct CoreHarness {
    core: OutstationCore<MockOutstationApplication, DatabaseOwner>,
    pub(crate) application_data: Arc<Mutex<ApplicationData>>,
    control_statuses: ControlStatuses,
    requests_from_idle: Arc<AtomicBool>,
    /// where the requests come from
    source: FragmentAddr,
    /// what the core transmitted that the test hasn't looked at yet, oldest first
    sent: VecDeque<Sent>,
    /// the most frames a response needs, from the largest configured response size
    frames_per_response: usize,
    /// the deadline the core returned when it last waited
    deadline: Option<MonotonicTime>,
    events: EventReceiver,
    /// declared last, so it still bounds the checks the harness makes when it drops
    _bound: WallClockBound,
}

pub(crate) fn new_harness(config: OutstationConfig) -> CoreHarness {
    new_harness_with(config, default_database())
}

/// A harness whose outstation has a database configured by `database`
pub(crate) fn new_harness_with(config: OutstationConfig, database: DatabaseConfig) -> CoreHarness {
    CoreHarness::new(config, database, |_| {})
}

/// A harness whose outstation, configured for unsolicited responses, had its null unsolicited
/// response confirmed and unsolicited responses enabled for classes 1, 2 and 3
pub(crate) fn new_unsolicited_harness(
    config: OutstationConfig,
    database: DatabaseConfig,
) -> CoreHarness {
    let mut harness = new_harness_with(config, database);
    harness.confirm_null_unsolicited();
    harness.enable_unsolicited();
    harness
}

/// A harness whose mock application `setup` configures before the outstation starts, so that what
/// the outstation sends at startup already reflects it
pub(crate) fn new_harness_with_application<F: FnOnce(&mut ApplicationData)>(
    config: OutstationConfig,
    setup: F,
) -> CoreHarness {
    CoreHarness::new(config, default_database(), setup)
}

/// The frames of a response the core hasn't written the last frame of
#[derive(Debug, Default, PartialEq)]
struct Partial {
    data: Vec<u8>,
    frames: usize,
}

/// The polls of one step at the latest instant it polled at
struct Progress {
    step: &'static str,
    instant: Option<MonotonicTime>,
    polls: usize,
}

impl Progress {
    fn new(step: &'static str) -> Self {
        Self {
            step,
            instant: None,
            polls: 0,
        }
    }

    /// Count a poll at `now`, failing the step if the core was polled too often at that instant
    fn poll_at(&mut self, now: MonotonicTime) {
        if self.instant != Some(now) {
            self.instant = Some(now);
            self.polls = 0;
        }
        self.polls = self.polls.saturating_add(1);
        assert!(
            self.polls <= POLLS_PER_INSTANT,
            "{}: the outstation was polled more than {POLLS_PER_INSTANT} times at {now:?} without \
             waiting for input or time",
            self.step
        );
    }
}

/// The time on the test clock
fn read_clock(data: &Mutex<ApplicationData>) -> MonotonicTime {
    data.lock()
        .unwrap()
        .test_clock
        .expect("the core harness sets the test clock")
}

/// `time` as the core sees it: the outstation never reads the wall time
fn at(time: MonotonicTime) -> Now {
    Now {
        monotonic: time,
        wall: None,
    }
}

impl CoreHarness {
    /// A core over a new database, run until it waits, so whatever it sends at startup is there
    /// to expect
    fn new<F: FnOnce(&mut ApplicationData)>(
        config: OutstationConfig,
        database: DatabaseConfig,
        setup: F,
    ) -> Self {
        let bound = WallClockBound::new();
        let (sender, events) = event_handlers();
        let (settings, application) = MockOutstationApplication::create(sender);
        let start = MonotonicTime::from_elapsed(Duration::ZERO);
        {
            let mut data = settings.data.lock().unwrap();
            data.test_clock = Some(start);
            setup(&mut data);
        }

        let mut database = DatabaseOwner::new(database);
        let max_read_selection = database.with_database(|db| db.max_read_selection());
        let mut core = OutstationCore::new(
            &config,
            PhysAddr::NONE,
            database,
            max_read_selection,
            application,
            start,
        );
        core.set_decode_level(DECODE_LEVEL);
        let source = FragmentAddr {
            link: config.master_address,
            phys: PhysAddr::NONE,
        };
        let largest = config
            .solicited_buffer_size
            .value()
            .max(config.unsolicited_buffer_size.value());

        let mut harness = Self {
            core,
            application_data: settings.data,
            control_statuses: settings.statuses,
            requests_from_idle: settings.requests_from_idle,
            source,
            sent: VecDeque::new(),
            frames_per_response: div_ceil::<MAX_APP_BYTES_PER_FRAME>(largest),
            deadline: None,
            events,
            _bound: bound,
        };
        harness.run_until_idle(&mut Progress::new("startup"));
        harness
    }

    // ---------- steps ----------

    /// Hand the core `request` as one fragment from the master, then run it until it waits
    pub(crate) fn send_and_process(&mut self, request: &[u8]) {
        self.process(None, request);
    }

    pub(crate) fn test_request_response(&mut self, request: &[u8], response: &[u8]) {
        self.send_and_process(request);
        self.expect_response(response);
    }

    /// Hand the core `request` sent to the broadcast address of `mode`, then run it until it waits
    pub(crate) fn send_broadcast(&mut self, mode: BroadcastConfirmMode, request: &[u8]) {
        self.process(Some(mode), request);
    }

    /// Hand the core `request` as one fragment from the master, sent to the broadcast address of
    /// `broadcast` if any, then run it until it waits
    fn process(&mut self, broadcast: Option<BroadcastConfirmMode>, request: &[u8]) {
        // otherwise a response sent before the request it should wait for would look like one sent
        // after it
        assert_eq!(
            self.sent.front(),
            None,
            "examine what the outstation sent before sending it a request"
        );
        let mut progress = Progress::new("handle_input");
        let input = TransportData::Fragment(Fragment {
            info: FragmentInfo::new(self.source, broadcast),
            data: request,
        });
        {
            let now = read_clock(&self.application_data);
            let mut future = pin!(self.core.handle_input(input, at(now)));
            progress.poll_at(now);
            while poll_once(future.as_mut()).is_pending() {
                progress.poll_at(read_clock(&self.application_data));
            }
        }
        self.run_until_idle(&mut progress);
    }

    /// Change the database without notifying the core, as its own accesses don't, then run the core
    /// until it waits, as a driver woken by the change would
    pub(crate) fn transaction<R, F: FnOnce(&mut Database) -> R>(&mut self, func: F) -> R {
        let result = self.core.transaction(func);
        self.run_until_idle(&mut Progress::new("transaction"));
        result
    }

    /// Move the test clock ahead by `duration`, polling the core at each deadline it returns on the
    /// way, as a driver sleeping until each deadline would. The core isn't polled at the end unless
    /// a deadline falls there, since a driver would still be asleep
    pub(crate) fn advance(&mut self, duration: Duration) {
        let mut progress = Progress::new("advance");
        let target = read_clock(&self.application_data).saturating_add(duration);
        while let Some(due) = self.deadline.filter(|due| *due <= target) {
            self.set_time(due);
            if let Some(next) = self.run_until_idle(&mut progress) {
                assert!(
                    next > due,
                    "advance: polled at its deadline {due:?}, the outstation returned the \
                     deadline {next:?}, which isn't later"
                );
            }
        }
        self.set_time(target);
    }

    /// Move the test clock to the core's next deadline and run the core there, as a driver
    /// sleeping until it would, checking the deadline it returns as [`Self::advance`] does
    pub(crate) fn advance_to_next_deadline(&mut self) {
        let due = self
            .deadline
            .expect("the outstation waits without a deadline");
        let now = read_clock(&self.application_data);
        self.advance(due.saturating_duration_since(now));
    }

    /// Reset the core as a dropped connection does, then run it until it waits, so whatever it
    /// sends at the start of the new connection is there to expect
    pub(crate) fn reconnect(&mut self) {
        self.core.reset();
        self.run_until_idle(&mut Progress::new("reconnect"));
    }

    /// Poll the core, recording each transmission and reporting each of its frames written at the
    /// time on the clock then, until the core waits; returns the deadline it waits for
    fn run_until_idle(&mut self, progress: &mut Progress) -> Option<MonotonicTime> {
        let mut partial = Partial::default();
        loop {
            let now = read_clock(&self.application_data);
            // the next frame of a response is progress, bounded by the response's size instead
            if partial.frames == 0 {
                progress.poll_at(now);
            }
            match self.core.poll(at(now)) {
                Output::Wait(deadline) => {
                    assert_eq!(
                        partial,
                        Partial::default(),
                        "the outstation waited with a response partly sent"
                    );
                    self.deadline = deadline;
                    return deadline;
                }
                Output::Transmit(tx) => {
                    let frame = tx.bytes().bytes.to_vec();
                    let ended = tx.written(at(read_clock(&self.application_data))).is_none();
                    self.collect(&frame, ended, &mut partial);
                }
            }
        }
    }

    /// Record a frame the core wrote, which `ended` its transmission or not: a link status
    /// request, or a segment of a response, which is recorded once its last segment is
    fn collect(&mut self, frame: &[u8], ended: bool, partial: &mut Partial) {
        match test_data::user_data(frame) {
            None => {
                assert_eq!(
                    partial.frames, 0,
                    "a link status request interrupted a response"
                );
                assert!(ended, "a link status request didn't end its transmission");
                self.sent.push_back(Sent::LinkStatusRequest);
            }
            Some((header, data)) => {
                assert_eq!(
                    ended, header.fin,
                    "FIN disagrees with the end of the transmission"
                );
                partial.frames = partial.frames.saturating_add(1);
                assert!(
                    partial.frames <= self.frames_per_response,
                    "a response took more than {} frames",
                    self.frames_per_response
                );
                partial.data.extend(data);
                if header.fin {
                    let response = std::mem::take(partial);
                    self.sent.push_back(Sent::Fragment(response.data));
                }
            }
        }
    }

    /// Move the test clock to `time` unless it is already past it
    fn set_time(&self, time: MonotonicTime) {
        let mut data = self.application_data.lock().unwrap();
        let clock = data
            .test_clock
            .as_mut()
            .expect("the core harness sets the test clock");
        *clock = time.max(*clock);
    }

    /// How far the test clock has moved since the harness started
    pub(crate) fn elapsed(&self) -> Duration {
        read_clock(&self.application_data).to_elapsed()
    }

    // ---------- exchanges that tests in several files share ----------

    /// Expect the null unsolicited response sent at startup, and confirm it
    pub(crate) fn confirm_null_unsolicited(&mut self) {
        self.expect_response(&null_unsolicited(0));
        self.check_events(&[Event::EnterUnsolicitedConfirmWait(0)]);
        self.send_and_process(&unsolicited_confirm(0));
        self.check_events(&[Event::UnsolicitedConfirmReceived(0)]);
    }

    /// Enable unsolicited responses for classes 1, 2 and 3, answered with the restart IIN
    pub(crate) fn enable_unsolicited(&mut self) {
        self.test_request_response(ENABLE_UNSOLICITED_SEQ_0, &empty_response(0, 0));
    }

    /// Run the core for `duration` and check that it sends nothing and makes no callbacks
    pub(crate) fn expect_silence(&mut self, duration: Duration) {
        self.advance(duration);
        self.expect_no_response();
        self.check_no_events();
    }

    /// With unsolicited responses enabled after the null response, add binary input 0's class 1
    /// event and expect the unsolicited response with sequence 1 that carries it, which waits for
    /// its confirm; returns that response
    pub(crate) fn send_unsolicited_event(&mut self) -> Vec<u8> {
        self.transaction(add_binary_event);
        let response = unsolicited(1, iin1::RESTART, &g2v1_events(0..1));
        self.expect_response(&response);
        self.check_events(&[Event::EnterUnsolicitedConfirmWait(1)]);
        response
    }

    /// Confirm the solicited response with `seq`, expecting the confirm to clear the events with
    /// the `cleared` ids, in order, and leave `remaining`
    pub(crate) fn confirm_solicited(
        &mut self,
        seq: u8,
        cleared: Range<u64>,
        remaining: BufferState,
    ) {
        self.send_and_process(&confirm(seq));
        self.check_cleared(Event::SolicitedConfirmReceived(seq), cleared, remaining);
    }

    /// Confirm the unsolicited response with `seq`, which carried events, expecting the confirm to
    /// clear the events with the `cleared` ids, in order, and leave `remaining`
    pub(crate) fn confirm_unsolicited(
        &mut self,
        seq: u8,
        cleared: Range<u64>,
        remaining: BufferState,
    ) {
        self.send_and_process(&unsolicited_confirm(seq));
        self.check_cleared(Event::UnsolicitedConfirmReceived(seq), cleared, remaining);
    }

    fn check_cleared(&mut self, received: Event, cleared: Range<u64>, remaining: BufferState) {
        self.check_events(&[received, Event::BeginConfirm]);
        for id in cleared {
            self.check_events(&[Event::Cleared(id)]);
        }
        self.check_events(&[Event::EndConfirm(remaining)]);
    }

    // ---------- what the outstation sent ----------

    /// The next response the outstation sent that the test hasn't looked at, if any
    fn pop_response(&mut self) -> Option<Vec<u8>> {
        match self.sent.pop_front()? {
            Sent::Fragment(bytes) => Some(bytes),
            x => panic!("expected a response, but the outstation sent {x:?}"),
        }
    }

    pub(crate) fn expect_response(&mut self, response: &[u8]) {
        assert_eq!(self.pop_response().as_deref(), Some(response));
    }

    pub(crate) fn expect_write(&mut self) -> Vec<u8> {
        self.pop_response().expect("a response")
    }

    pub(crate) fn expect_link_status_request(&mut self) {
        assert_eq!(self.sent.pop_front(), Some(Sent::LinkStatusRequest));
    }

    pub(crate) fn expect_no_response(&mut self) {
        assert_eq!(self.sent.front(), None);
    }

    /// Every response the outstation sent that the test hasn't looked at
    pub(crate) fn drain_responses(&mut self) -> Vec<Vec<u8>> {
        std::iter::from_fn(|| self.pop_response()).collect()
    }

    // ---------- callbacks ----------

    pub(crate) fn next_event(&mut self) -> Event {
        self.events.next_event()
    }

    pub(crate) fn check_events(&mut self, expected: &[Event]) {
        self.events.check_events(expected);
    }

    pub(crate) fn check_no_events(&mut self) {
        self.events.check_no_events();
    }

    /// Every callback already made that the test hasn't looked at
    pub(crate) fn drain_events(&mut self) -> Vec<Event> {
        self.events.drain_events()
    }

    // ---------- settings ----------

    /// Make the control handler return `status` for every control at `index`
    pub(crate) fn set_control_status(&self, index: u16, status: CommandStatus) {
        self.control_statuses.lock().unwrap().insert(index, status);
    }

    /// Report each `on_request_from_idle` call from now on as [`Event::RequestFromIdle`]
    pub(crate) fn record_requests_from_idle(&self) {
        self.requests_from_idle.store(true, Ordering::Relaxed);
    }
}

/// A test examines everything the outstation sent and every callback it made, unless it already
/// failed
impl Drop for CoreHarness {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        assert_eq!(
            self.sent.front(),
            None,
            "the test ended without examining everything the outstation sent"
        );
        assert_eq!(
            self.events.poll(),
            None,
            "the test ended without examining every callback"
        );
    }
}
