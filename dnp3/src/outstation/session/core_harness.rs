// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A synchronous harness over [`OutstationCore`], driven only through its entry points
//!
//! The harness hands the core whole request fragments, as the transport would, and records what
//! the core transmits in order. After every step it polls the core until the core waits, so a test
//! sees every response and callback a step causes as soon as the step returns.
//!
//! Time is the mock application's test clock. It moves only when a test advances it, or when a
//! control callback with a delay advances it the way a slow application would use up time. The
//! harness reads it afresh for every call into the core.
//!
//! A step that keeps the core busy for more than [`STEP_BUDGET`] polls fails the test, and
//! [`bounded`](crate::util::test_support::bounded) ends a test stuck in a call that never returns.

use std::collections::VecDeque;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::core::{Output, OutstationCore};
use crate::app::control::CommandStatus;
use crate::decode::AppDecodeLevel;
use crate::link::header::BroadcastConfirmMode;
use crate::outstation::config::OutstationConfig;
use crate::outstation::database::{Database, DatabaseAccess, DatabaseConfig, DatabaseOwner};
use crate::outstation::tests::harness::{
    default_database, event_handlers, ApplicationData, ControlStatuses, Event, EventReceiver,
    MockOutstationApplication,
};
use crate::phys::PhysAddr;
use crate::transport::{Fragment, FragmentAddr, FragmentInfo, Outbound, TransportData};
use crate::util::clock::{MonotonicTime, Now};
use crate::util::test_support::poll_once;

/// the application decode level of the Tokio runner, whose suites this harness takes over
const DECODE_LEVEL: AppDecodeLevel = AppDecodeLevel::ObjectValues;

/// How many times one step may poll the core or its input future before the test fails
///
/// A step makes a few polls for each response it sends and each deadline it passes, so a core that
/// keeps asking to be polled without settling uses this up quickly.
const STEP_BUDGET: usize = 1000;

/// What the outstation transmitted
#[derive(Debug, PartialEq)]
pub(crate) enum Sent {
    Fragment(Vec<u8>),
    LinkStatusRequest,
}

impl From<Outbound<'_>> for Sent {
    fn from(outbound: Outbound<'_>) -> Self {
        match outbound {
            Outbound::Fragment { bytes, .. } => Self::Fragment(bytes.to_vec()),
            Outbound::LinkStatusRequest { .. } => Self::LinkStatusRequest,
        }
    }
}

/// An outstation core with the mock application, its database and its test clock
pub(crate) struct CoreHarness {
    core: OutstationCore<MockOutstationApplication, DatabaseOwner>,
    pub(crate) application_data: Arc<Mutex<ApplicationData>>,
    control_statuses: ControlStatuses,
    requests_from_idle: Arc<AtomicBool>,
    /// where the requests come from
    info: FragmentInfo,
    /// what the core transmitted that the test hasn't looked at yet, oldest first
    sent: VecDeque<Sent>,
    events: EventReceiver,
}

pub(crate) fn new_harness(config: OutstationConfig) -> CoreHarness {
    new_harness_with(config, default_database())
}

/// A harness whose outstation has a database configured by `database`
pub(crate) fn new_harness_with(config: OutstationConfig, database: DatabaseConfig) -> CoreHarness {
    CoreHarness::new(config, database, None)
}

pub(crate) fn new_harness_for_broadcast(
    config: OutstationConfig,
    broadcast: BroadcastConfirmMode,
) -> CoreHarness {
    CoreHarness::new(config, default_database(), Some(broadcast))
}

/// The polls left to the current step
struct Budget {
    left: usize,
    step: &'static str,
}

impl Budget {
    fn new(step: &'static str) -> Self {
        Self {
            left: STEP_BUDGET,
            step,
        }
    }

    fn spend(&mut self) {
        self.left = self.left.checked_sub(1).unwrap_or_else(|| {
            panic!(
                "the outstation didn't settle within {STEP_BUDGET} polls in {}",
                self.step
            )
        });
    }
}

/// The time on the test clock: the outstation never reads the wall time
fn now(data: &Mutex<ApplicationData>) -> Now {
    let monotonic = data
        .lock()
        .unwrap()
        .test_clock
        .expect("the core harness sets the test clock");
    Now {
        monotonic,
        wall: None,
    }
}

impl CoreHarness {
    /// A core over a new database, run until it waits, so whatever it sends at startup is there
    /// to expect
    fn new(
        config: OutstationConfig,
        database: DatabaseConfig,
        broadcast: Option<BroadcastConfirmMode>,
    ) -> Self {
        let (sender, events) = event_handlers();
        let (settings, application) = MockOutstationApplication::create(sender);
        let start = MonotonicTime::from_elapsed(Duration::ZERO);
        settings.data.lock().unwrap().test_clock = Some(start);

        let mut database = DatabaseOwner::new(database);
        let max_read_selection = database.with_database(|db| db.max_read_selection());
        let core = OutstationCore::new(&config, database, max_read_selection, application, start);
        let source = FragmentAddr {
            link: config.master_address,
            phys: PhysAddr::NONE,
        };

        let mut harness = Self {
            core,
            application_data: settings.data,
            control_statuses: settings.statuses,
            requests_from_idle: settings.requests_from_idle,
            info: FragmentInfo::new(source, broadcast),
            sent: VecDeque::new(),
            events,
        };
        harness.run_until_idle(&mut Budget::new("startup"));
        harness
    }

    // ---------- steps ----------

    /// Hand the core `request` as one fragment from the master, then run it until it waits
    pub(crate) fn send_and_process(&mut self, request: &[u8]) {
        let mut budget = Budget::new("handle_input");
        let input = TransportData::Fragment(Fragment {
            info: self.info,
            data: request,
        });
        {
            let now = now(&self.application_data);
            let mut future = pin!(self.core.handle_input(input, DECODE_LEVEL, now));
            while poll_once(future.as_mut()).is_pending() {
                budget.spend();
            }
        }
        self.run_until_idle(&mut budget);
    }

    pub(crate) fn test_request_response(&mut self, request: &[u8], response: &[u8]) {
        self.send_and_process(request);
        self.expect_response(response);
    }

    /// Change the database without notifying the core, as its own accesses don't, then run the core
    /// until it waits, as a driver woken by the change would
    pub(crate) fn transaction<R, F: FnOnce(&mut Database) -> R>(&mut self, func: F) -> R {
        let result = self.core.transaction(func);
        self.run_until_idle(&mut Budget::new("transaction"));
        result
    }

    /// Move the test clock ahead by `duration`, stopping at every deadline the core returns on the
    /// way, as a driver sleeping until each deadline would
    pub(crate) fn advance(&mut self, duration: Duration) {
        let mut budget = Budget::new("advance");
        let target = now(&self.application_data)
            .monotonic
            .saturating_add(duration);
        let mut deadline = self.run_until_idle(&mut budget);
        while let Some(due) = deadline.filter(|due| *due <= target) {
            self.set_time(due);
            deadline = self.run_until_idle(&mut budget);
        }
        self.set_time(target);
        self.run_until_idle(&mut budget);
    }

    /// Poll the core, recording each transmission and reporting it sent at the time on the clock
    /// then, until the core waits; returns the deadline it waits for
    fn run_until_idle(&mut self, budget: &mut Budget) -> Option<MonotonicTime> {
        loop {
            budget.spend();
            match self.core.poll(now(&self.application_data)) {
                Output::Wait(deadline) => return deadline,
                Output::Transmit(tx) => {
                    self.sent.push_back(tx.outbound().into());
                    tx.sent(now(&self.application_data));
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

    // ---------- what the outstation sent ----------

    pub(crate) fn expect_response(&mut self, response: &[u8]) {
        assert_eq!(
            self.sent.pop_front(),
            Some(Sent::Fragment(response.to_vec()))
        );
    }

    pub(crate) fn expect_write(&mut self) -> Vec<u8> {
        match self.sent.pop_front() {
            Some(Sent::Fragment(bytes)) => bytes,
            x => panic!("Expected write but got: {x:?}"),
        }
    }

    pub(crate) fn expect_link_status_request(&mut self) {
        assert_eq!(self.sent.pop_front(), Some(Sent::LinkStatusRequest));
    }

    pub(crate) fn expect_no_response(&mut self) {
        assert_eq!(self.sent.front(), None);
    }

    // ---------- callbacks ----------

    pub(crate) fn next_event(&mut self) -> Event {
        match self.events.poll() {
            Some(event) => event,
            None => panic!("Expected an event but no event ready"),
        }
    }

    pub(crate) fn check_events(&mut self, expected: &[Event]) {
        for event in expected {
            match self.events.poll() {
                Some(next) => {
                    if next != *event {
                        panic!("Expected {event:?} but next event is {next:?}")
                    }
                }
                None => panic!("Expected {event:?} but no event ready"),
            }
        }
    }

    pub(crate) fn check_no_events(&mut self) {
        if let Some(x) = self.events.poll() {
            panic!("expected no events, but next event is: {x:?}")
        }
    }

    // ---------- settings ----------

    /// Change the broadcast address of the requests sent from now on
    pub(crate) fn set_broadcast(&mut self, broadcast: Option<BroadcastConfirmMode>) {
        self.info.broadcast = broadcast;
    }
}

/// The rest of the older runner's interface, kept with the same names and meaning
#[expect(
    dead_code,
    reason = "the suites that still use the Tokio runner use these"
)]
impl CoreHarness {
    /// Reset the core as a dropped connection does, then run it until it waits, so whatever it
    /// sends at the start of the new connection is there to expect
    pub(crate) fn reconnect(&mut self) {
        self.core.reset();
        self.run_until_idle(&mut Budget::new("reconnect"));
    }

    /// Move the test clock to the core's next deadline and run the core there
    pub(crate) fn advance_to_next_deadline(&mut self) {
        let mut budget = Budget::new("advance_to_next_deadline");
        let deadline = self
            .run_until_idle(&mut budget)
            .expect("the outstation waits without a deadline");
        self.set_time(deadline);
        self.run_until_idle(&mut budget);
    }

    /// The next response the outstation sent that the test hasn't looked at, if any
    pub(crate) fn pop_response(&mut self) -> Option<Vec<u8>> {
        match self.sent.pop_front()? {
            Sent::Fragment(bytes) => Some(bytes),
            x => panic!("Expected write but got: {x:?}"),
        }
    }

    /// Every response the outstation sent that the test hasn't looked at
    pub(crate) fn drain_responses(&mut self) -> Vec<Vec<u8>> {
        std::iter::from_fn(|| self.pop_response()).collect()
    }

    pub(crate) fn wait_for_events(&mut self, expected: &[Event]) {
        self.check_events(expected);
    }

    pub(crate) fn poll_event(&mut self) -> Option<Event> {
        self.events.poll()
    }

    /// Every event already reported
    pub(crate) fn drain_events(&mut self) -> Vec<Event> {
        std::iter::from_fn(|| self.events.poll()).collect()
    }

    /// Make the control handler return `status` for every control at `index`
    pub(crate) fn set_control_status(&self, index: u16, status: CommandStatus) {
        self.control_statuses.lock().unwrap().insert(index, status);
    }

    /// Report each `on_request_from_idle` call from now on as [`Event::RequestFromIdle`]
    pub(crate) fn record_requests_from_idle(&self) {
        self.requests_from_idle.store(true, Ordering::Relaxed);
    }
}
