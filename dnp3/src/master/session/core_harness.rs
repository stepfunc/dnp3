// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A synchronous harness over [`MasterCore`], driven only through its entry points
//!
//! The harness owns a core with one association, whose application is the tests' [`TestApp`], and
//! makes requests by calling the core's request methods, each with a sink whose result the test
//! reads from a [`Slot`]. After every step it polls the core until the core waits, recording what
//! the core transmits, in order, with its destination and the time it was sent. So a test sees
//! every request, confirm and completion a step causes as soon as the step returns, and examines
//! everything the master sent before the harness drops.
//!
//! The test sees one addressed application fragment, or link status request, for each
//! transmission, and hands the core response fragments as the transport would. Only
//! [`MasterHarness::run_until_idle`], which collects transmissions, and
//! [`MasterHarness::process_response_from`], which feeds input, know how the core transmits and
//! receives, so a core that writes frames and reads bytes changes only those two.
//!
//! Time is a test clock that starts at zero and moves only when a test advances it. The harness
//! reads it afresh for every call into the core, and polls the core only at the deadlines the core
//! returned, as a driver sleeping until each one would.
//!
//! A step fails when the core stops making progress: when it is polled more than
//! [`POLLS_PER_INSTANT`] times at one instant, or when [`MasterHarness::advance`] polls it at a
//! deadline and it returns one that isn't later. The harness also bounds the test's wall-clock time,
//! for a call that never returns.

use std::collections::VecDeque;
use std::pin::pin;
use std::time::Duration;

use super::core::{MasterCore, Output};
use crate::app::parse::options::ParseOptions;
use crate::app::{BufferSize, Period, Sequence, Timeout, Timestamp};
use crate::decode::AppDecodeLevel;
use crate::link::EndpointAddress;
use crate::master::association::AssociationConfig;
use crate::master::error::Refused;
use crate::master::poll::PollId;
use crate::master::test_fixtures::{fragment_addr, Slot, TestCompletions, TestSink};
use crate::master::tests::harness::requests::{
    disable_unsol_request, empty_response, enable_unsol_request, integrity_poll_request,
};
use crate::master::tests::harness::{AssocInfoEventQueue, ReadEventQueue, TestApp, TestTime};
use crate::master::{
    CommandError, CommandHeaders, CommandMode, MasterConfig, ReadRequest, TaskError, TimeSyncError,
    TimeSyncProcedure,
};
use crate::transport::{to_response, Fragment, FragmentInfo, Outbound, TransportData};
use crate::util::clock::{MonotonicTime, Now};
use crate::util::end::EndReason;
use crate::util::test_support::{poll_once, WallClockBound};

/// The address of the association's outstation
const OUTSTATION: EndpointAddress = EndpointAddress::raw(1024);

/// The level the harness logs responses at, as the transport would
const DECODE_LEVEL: AppDecodeLevel = AppDecodeLevel::ObjectValues;

/// The wall time when the test clock starts, unlike the fixed system time [`TestTime::Fixed`]
/// reports
const WALL_EPOCH: Timestamp = Timestamp::new(1_600_000_000_000);

/// How many times a step may poll the core, or its input future, at one instant of the test clock
///
/// The core is polled a few times at an instant for each request it sends there, so a core that
/// keeps asking to be polled without waiting for input or time uses this up quickly.
const POLLS_PER_INSTANT: usize = 64;

type Core = MasterCore<TestApp, TestCompletions>;

/// A master with one association, whose application has the clock's system time
pub(crate) fn create_association(config: AssociationConfig) -> MasterHarness {
    create_association_with_time(config, TestTime::Clock)
}

/// Like [`create_association`], with the association's application telling the time as `time`
/// says
pub(crate) fn create_association_with_time(
    config: AssociationConfig,
    time: TestTime,
) -> MasterHarness {
    let config = AssociationConfig {
        response_timeout: Timeout::from_secs(1).unwrap(),
        ..config
    };
    MasterHarness::new(config, TestApp::new().time(time))
}

/// What the master transmitted
#[derive(Debug, PartialEq)]
enum Sent {
    Fragment(Vec<u8>),
    LinkStatusRequest,
}

/// A transmission: what it was, the outstation it went to, and when on the test clock
#[derive(Debug, PartialEq)]
struct Transmission {
    to: EndpointAddress,
    at: Duration,
    sent: Sent,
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
            "{}: the master was polled more than {POLLS_PER_INSTANT} times at {now:?} without \
             waiting for input or time",
            self.step
        );
    }
}

/// The time on the test clock `elapsed` after it started, as the core sees it
fn at(elapsed: Duration) -> Now {
    Now {
        monotonic: MonotonicTime::from_elapsed(elapsed),
        wall: WALL_EPOCH.checked_add(elapsed),
    }
}

/// A master core with one association and its test clock
pub(crate) struct MasterHarness {
    core: Core,
    /// the association's read callbacks
    pub(crate) read_events: ReadEventQueue,
    /// the association's diagnostic callbacks
    pub(crate) assoc_events: AssocInfoEventQueue,
    /// the association's outstation
    address: EndpointAddress,
    /// how the master parses responses
    parse_options: ParseOptions,
    /// the time on the test clock
    elapsed: Duration,
    /// the deadline the core returned when it last waited
    deadline: Option<MonotonicTime>,
    /// what the core transmitted that the test hasn't looked at yet, oldest first
    sent: VecDeque<Transmission>,
    /// declared last, so it still bounds the checks the harness makes when it drops
    _bound: WallClockBound,
}

impl MasterHarness {
    /// A core communicating since the clock started, with an association with `config` whose
    /// application is `app`, run until it waits, so whatever it sends at startup is there to expect
    fn new(config: AssociationConfig, app: TestApp) -> Self {
        let bound = WallClockBound::new();
        let master = MasterConfig::new(EndpointAddress::raw(1)).tx_buffer_size(BufferSize::min());
        let read_events = app.read_events();
        let assoc_events = app.assoc_events();
        let mut core = MasterCore::new(master.tx_buffer_size);
        let start = at(Duration::ZERO);
        core.begin_session(start);
        core.add_association(fragment_addr(OUTSTATION), config, app, start)
            .unwrap();

        let mut harness = Self {
            core,
            read_events,
            assoc_events,
            address: OUTSTATION,
            parse_options: master.parse_options(),
            elapsed: Duration::ZERO,
            deadline: None,
            sent: VecDeque::new(),
            _bound: bound,
        };
        harness.run_until_idle(&mut Progress::new("startup"));
        harness
    }

    // ---------- requests ----------

    pub(crate) fn read(&mut self, request: ReadRequest) -> Slot<Result<(), TaskError>> {
        self.request(|core, address, done| core.read(address, request, done))
    }

    pub(crate) fn operate(
        &mut self,
        mode: CommandMode,
        headers: CommandHeaders,
    ) -> Slot<Result<(), CommandError>> {
        self.request(|core, address, done| core.operate(address, mode, headers, done))
    }

    pub(crate) fn operate_no_ack(
        &mut self,
        headers: CommandHeaders,
    ) -> Slot<Result<(), TaskError>> {
        self.request(|core, address, done| core.operate_no_ack(address, headers, done))
    }

    pub(crate) fn synchronize_time(
        &mut self,
        procedure: TimeSyncProcedure,
    ) -> Slot<Result<(), TimeSyncError>> {
        self.request(|core, address, done| core.synchronize_time(address, procedure, done))
    }

    /// Make a request of the association with `submit`, then run the core until it waits
    fn request<T, F>(&mut self, submit: F) -> Slot<T>
    where
        T: 'static,
        F: FnOnce(&mut Core, EndpointAddress, TestSink<T>) -> Result<(), Refused>,
    {
        let (done, slot) = TestSink::kept();
        // a refused request is completed at once, which its slot shows
        let _admission = submit(&mut self.core, self.address, done);
        self.run_until_idle(&mut Progress::new("request"));
        slot
    }

    /// Add a poll of `request` to the association, then run the core until it waits
    pub(crate) fn add_poll(&mut self, request: ReadRequest, period: Duration) -> PollId {
        let id = self
            .core
            .add_poll(
                self.address,
                request,
                Period::saturating(period),
                self.now(),
            )
            .unwrap();
        self.run_until_idle(&mut Progress::new("add_poll"));
        id
    }

    // ---------- steps ----------

    /// End the session for `reason`, as the driver does when communication is disabled or the
    /// connection is lost, then run the core until it waits
    pub(crate) fn end_session(&mut self, reason: EndReason) {
        self.core.end_session(reason, self.now());
        self.run_until_idle(&mut Progress::new("end_session"));
    }

    /// Hand the core `response` from the association's outstation, then run it until it waits
    pub(crate) fn process_response(&mut self, response: &[u8]) {
        self.process_response_from(self.address, response);
    }

    /// Hand the core `response` as one fragment from the outstation at `source`, as the transport
    /// would, then run it until it waits
    pub(crate) fn process_response_from(&mut self, source: EndpointAddress, response: &[u8]) {
        // otherwise a request sent before the response it should wait for would look like one sent
        // after it
        assert_eq!(
            self.sent.front(),
            None,
            "examine what the master sent before it receives a response"
        );
        let mut progress = Progress::new("handle_input");
        let data = TransportData::Fragment(Fragment {
            info: FragmentInfo::new(fragment_addr(source), None),
            data: response,
        });
        let input = to_response(data, self.parse_options, DECODE_LEVEL);
        {
            let now = self.now();
            let mut future = pin!(self.core.handle_input(input, now));
            progress.poll_at(now.monotonic);
            while poll_once(future.as_mut()).is_pending() {
                progress.poll_at(now.monotonic);
            }
        }
        self.run_until_idle(&mut progress);
    }

    /// Move the test clock ahead by `duration`, polling the core at each deadline it returns on the
    /// way, as a driver sleeping until each deadline would. The core isn't polled at the end unless
    /// a deadline falls there, since a driver would still be asleep
    pub(crate) fn advance(&mut self, duration: Duration) {
        let mut progress = Progress::new("advance");
        let target = self.elapsed.saturating_add(duration);
        while let Some(due) = self.deadline.filter(|due| due.to_elapsed() <= target) {
            self.elapsed = self.elapsed.max(due.to_elapsed());
            if let Some(next) = self.run_until_idle(&mut progress) {
                assert!(
                    next > due,
                    "advance: polled at its deadline {due:?}, the master returned the deadline \
                     {next:?}, which isn't later"
                );
            }
        }
        self.elapsed = target;
    }

    /// Move the test clock to the core's next deadline and run the core there, as a driver
    /// sleeping until it would, checking the deadline it returns as [`Self::advance`] does
    pub(crate) fn advance_to_next_deadline(&mut self) {
        let due = self.deadline.expect("the master waits without a deadline");
        self.advance(due.to_elapsed().saturating_sub(self.elapsed));
    }

    /// How far the test clock has moved since the harness started
    pub(crate) fn elapsed(&self) -> Duration {
        self.elapsed
    }

    fn now(&self) -> Now {
        at(self.elapsed)
    }

    /// Poll the core, recording each transmission and reporting it written at the time on the
    /// clock then, until the core waits; returns the deadline it waits for
    fn run_until_idle(&mut self, progress: &mut Progress) -> Option<MonotonicTime> {
        loop {
            let now = self.now();
            progress.poll_at(now.monotonic);
            match self.core.poll(now) {
                Output::Wait(deadline) => {
                    self.deadline = deadline;
                    return deadline;
                }
                Output::Repoll => {}
                Output::Transmit(tx) => {
                    self.sent.push_back(collect(tx.outbound(), self.elapsed));
                    tx.sent(at(self.elapsed));
                }
            }
        }
    }

    // ---------- exchanges ----------

    /// Answer the default startup tasks, DISABLE_UNSOLICITED, the integrity scan and
    /// ENABLE_UNSOLICITED, starting with sequence `seq`, expecting each request as soon as the one
    /// before is answered
    pub(crate) fn startup_procedure(&mut self, seq: &mut Sequence) {
        self.expect_write_and_respond(
            &disable_unsol_request(*seq),
            &empty_response(seq.increment()),
        );
        self.expect_write_and_respond(
            &integrity_poll_request(*seq),
            &empty_response(seq.increment()),
        );
        self.expect_write_and_respond(
            &enable_unsol_request(*seq),
            &empty_response(seq.increment()),
        );
    }

    pub(crate) fn expect_write_and_respond(&mut self, expected: &[u8], response: &[u8]) {
        self.expect_write(expected);
        self.process_response(response);
    }

    pub(crate) fn read_and_expect_write(&mut self, response: &[u8], expected: &[u8]) {
        self.process_response(response);
        self.expect_write(expected);
    }

    // ---------- what the master sent ----------

    /// Expect the next transmission the test hasn't looked at to be `expected`, sent to the
    /// association's outstation
    pub(crate) fn expect_write(&mut self, expected: &[u8]) {
        let next = self.sent.pop_front().map(|x| (x.to, x.sent));
        assert_eq!(
            next,
            Some((self.address, Sent::Fragment(expected.to_vec())))
        );
    }

    /// Like [`Self::expect_write`], sent when the test clock read `at`
    pub(crate) fn expect_write_at(&mut self, at: Duration, expected: &[u8]) {
        let expected = Transmission {
            to: self.address,
            at,
            sent: Sent::Fragment(expected.to_vec()),
        };
        assert_eq!(self.sent.pop_front(), Some(expected));
    }

    /// The master sent nothing the test hasn't looked at
    pub(crate) fn assert_no_events(&mut self) {
        assert_eq!(self.sent.front(), None);
    }

    /// Run the core for `duration` and check that it sends nothing
    pub(crate) fn expect_idle_for(&mut self, duration: Duration) {
        self.advance(duration);
        self.assert_no_events();
    }
}

/// The transmission of `outbound`, sent `at` this time on the test clock
fn collect(outbound: Outbound<'_>, at: Duration) -> Transmission {
    let (to, sent) = match outbound {
        Outbound::Fragment { destination, bytes } => {
            (destination.link, Sent::Fragment(bytes.to_vec()))
        }
        Outbound::LinkStatusRequest { destination } => (destination.link, Sent::LinkStatusRequest),
    };
    Transmission { to, at, sent }
}

/// A test examines everything the master sent, unless it already failed
impl Drop for MasterHarness {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        assert_eq!(
            self.sent.front(),
            None,
            "the test ended without examining everything the master sent"
        );
    }
}
