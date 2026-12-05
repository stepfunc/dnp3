// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A synchronous harness over [`MasterCore`], driven only through its entry points
//!
//! The harness owns a core with one association, whose application is the tests' [`TestApp`], and
//! makes requests by calling the core's request methods, each with a sink whose result the test
//! reads from a [`Slot`]. Tests may add more associations and make requests of them through
//! [`MasterHarness::association`]. After every step the harness polls the core until the core
//! waits, recording what the core transmits, in order, with its destination and the time it was
//! sent. So a test sees every request, confirm and completion a step causes as soon as the step
//! returns, and examines everything the master sent before the harness drops.
//!
//! The core transmits link frames, which the harness collects into the addressed application
//! fragment, or link status request, each transmission carries: the test sees one for each
//! transmission. The test hands the core response fragments and link status replies, which the
//! harness frames as the outstation would and feeds the core's read arm. Only
//! [`write_transmission`], which collects transmissions, and [`read_input`], which feeds input,
//! know how the core transmits and receives.
//!
//! Time is a test clock that starts at zero and moves only when a test advances it. The harness
//! reads it afresh for every call into the core, and polls the core only at the deadlines the core
//! returned, as a driver sleeping until each one would. Examining what the master sent never moves
//! the clock, so a request sent early or late can't hide behind an implicit wait.
//!
//! A step fails when the core stops making progress: when it is polled more than
//! [`POLLS_PER_INSTANT`] times at one instant, not counting the polls for the frames after the
//! first of a transmission, which are bounded by the frames its formatted fragment occupies. A
//! deadline already due when the core returns it is polled at once, as a driver would, so a core
//! that keeps returning one uses up that budget too. A step also fails when the core stops offering frames
//! with a transmission partly written, or when the end of a transmission that `written` reports
//! disagrees with the frame's FIN. The harness also bounds the test's wall-clock time, for a call
//! that never returns.
//!
//! [`POLLS_PER_INSTANT`]: crate::util::test_support::POLLS_PER_INSTANT

use std::collections::VecDeque;
use std::pin::pin;
use std::time::Duration;

use super::core::{MasterCore, SessionStart};
use crate::app::{BufferSize, FunctionCode, Period, Permissions, Sequence, Timeout, Timestamp};
use crate::decode::{AppDecodeLevel, CoreDecodeLevel, LinkDecodeLevel, TransportDecodeLevel};
use crate::link::constant::{LINK_HEADER_LENGTH, MAX_APP_BYTES_PER_FRAME};
use crate::link::header::{ControlField, Header};
use crate::link::{test_data, EndpointAddress, LinkConfig, LinkRole};
use crate::master::association::{AssociationConfig, AssociationMap};
use crate::master::completion::Completions;
use crate::master::error::{AssociationErrorKind, PollErrorKind, Refused};
use crate::master::poll::PollId;
use crate::master::tasks::file::open::OpenFileRequest;
use crate::master::test_fixtures::{fragment_addr, Slot, TestCompletions, TestSink};
use crate::master::tests::harness::requests::{
    disable_unsol_request, empty_response, enable_unsol_request, integrity_poll_request,
};
use crate::master::tests::harness::{
    startup_events, AssocInfoEventQueue, ReadEvent, ReadEventHandler, ReadEventQueue, TestApp,
    TestFileReader, TestTime,
};
use crate::master::{
    AuthKey, BlockNumber, CommandError, CommandHeaders, CommandMode, DeadBandHeader, DirReadConfig,
    FileCredentials, FileError, FileHandle, FileInfo, FileMode, FileReadConfig, MasterApplication,
    MasterConfig, OpenFile, ReadRequest, ReadType, Request, TaskError, TimeSyncError,
    TimeSyncProcedure,
};
use crate::phys::PhysAddr;
use crate::transport::real::reader::ReceiveConfig;
use crate::transport::real::sequence::Sequence as TransportSequence;
use crate::transport::real::token::{Input, Output, ReadStep, Transmit};
use crate::transport::real::writer::fragment_frames;
use crate::util::clock::{MonotonicTime, Now};
use crate::util::div_ceil;
use crate::util::end::EndReason;
use crate::util::test_support::{poll_once, Progress, Sent, WallClockBound};

/// The address of the association's outstation
const OUTSTATION: EndpointAddress = EndpointAddress::raw(1024);

/// The master's link address
const MASTER: EndpointAddress = EndpointAddress::raw(1);

/// the decode level the core logs at: requests and responses in the most detail, frames not at all
const DECODE_LEVEL: CoreDecodeLevel = CoreDecodeLevel {
    application: AppDecodeLevel::ObjectValues,
    transport: TransportDecodeLevel::Nothing,
    link: LinkDecodeLevel::Nothing,
};

/// The wall time when the test clock starts, unlike the fixed system time [`TestTime::Fixed`]
/// reports
const WALL_EPOCH: Timestamp = Timestamp::new(1_600_000_000_000);

type Core = MasterCore<TestApp, TestCompletions>;

/// A master with one association, whose application has the clock's system time, waiting a second
/// for each response whatever `config` says
pub(crate) fn create_association(config: AssociationConfig) -> MasterHarness {
    create_association_with_time(config, TestTime::Clock)
}

/// A master with an association with `config`, as [`create_association`] makes it, that finished
/// the default startup, which [`MasterHarness::startup_procedure`] answers; checks the callbacks
/// startup made, in order, and examines them, so the test sees only what follows. Returns the
/// sequence of the association's next request
pub(crate) fn started_association(config: AssociationConfig) -> (MasterHarness, Sequence) {
    let mut harness = create_association(config);
    let mut seq = Sequence::default();
    harness.startup_procedure(&mut seq);
    assert_eq!(
        harness.read_events.pop(),
        [
            ReadEvent::BeginFragment(ReadType::StartupIntegrity),
            ReadEvent::EndFragment(ReadType::StartupIntegrity),
        ]
    );
    assert_eq!(harness.assoc_events.pop(), startup_events(0));
    (harness, seq)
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
    create_association_as_configured(config, time)
}

/// A master with one association with `config` as it is, including its response timeout, whose
/// application tells the time as `time` says
pub(crate) fn create_association_as_configured(
    config: AssociationConfig,
    time: TestTime,
) -> MasterHarness {
    MasterHarness::new(config, TestApp::new().time(time))
}

/// A transmission: what it was, the outstation it went to, and when on the test clock
#[derive(Debug, PartialEq)]
pub(crate) struct Transmission {
    pub(crate) to: EndpointAddress,
    pub(crate) at: Duration,
    pub(crate) sent: Sent,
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
    /// the transport sequence of the frames that carry the responses
    seq: TransportSequence,
    /// the time on the test clock
    elapsed: Duration,
    /// the deadline the core returned when it last waited
    deadline: Option<MonotonicTime>,
    /// what the core transmitted that the test hasn't looked at yet, oldest first
    sent: VecDeque<Transmission>,
    /// bounds dropping the core as well as the test
    _bound: WallClockBound,
}

impl MasterHarness {
    /// A core communicating since the clock started, with an association with `config` whose
    /// application is `app`, run until it waits, so whatever it sends at startup is there to expect
    fn new(config: AssociationConfig, app: TestApp) -> Self {
        let bound = WallClockBound::new();
        let master = MasterConfig::new(MASTER).tx_buffer_size(BufferSize::min());
        let read_events = app.read_events();
        let assoc_events = app.assoc_events();
        let mut core = MasterCore::new(&master, stream(), AssociationMap::new());
        core.set_decode_level(DECODE_LEVEL);
        let start = at(Duration::ZERO);
        core.begin_session(SessionStart::at(start));
        core.add_association(fragment_addr(OUTSTATION), config, app, start)
            .unwrap();

        let mut harness = Self {
            core,
            read_events,
            assoc_events,
            address: OUTSTATION,
            seq: TransportSequence::default(),
            elapsed: Duration::ZERO,
            deadline: None,
            sent: VecDeque::new(),
            _bound: bound,
        };
        harness.run_until_idle(&mut Progress::new("startup"));
        harness
    }

    // ---------- requests of the association ----------

    pub(crate) fn read(&mut self, request: ReadRequest) -> Slot<Result<(), TaskError>> {
        self.request(|core, address, done| core.read(address, request, done))
    }

    pub(crate) fn read_with(
        &mut self,
        request: ReadRequest,
        reader: ReadEventHandler,
    ) -> Slot<Result<(), TaskError>> {
        let reader = Box::new(reader);
        self.request(|core, address, done| core.read_with(address, request, reader, done))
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

    pub(crate) fn send_and_expect_empty_response(
        &mut self,
        function: FunctionCode,
        request: Request,
    ) -> Slot<Result<(), TaskError>> {
        self.request(|core, address, done| {
            core.expect_empty_response(address, function, request, done)
        })
    }

    pub(crate) fn cold_restart(&mut self) -> Slot<Result<Duration, TaskError>> {
        self.request(|core, address, done| core.cold_restart(address, done))
    }

    pub(crate) fn warm_restart(&mut self) -> Slot<Result<Duration, TaskError>> {
        self.request(|core, address, done| core.warm_restart(address, done))
    }

    pub(crate) fn write_dead_bands(
        &mut self,
        headers: Vec<DeadBandHeader>,
    ) -> Slot<Result<(), TaskError>> {
        self.request(|core, address, done| core.write_dead_bands(address, headers, done))
    }

    pub(crate) fn check_link_status(&mut self) -> Slot<Result<(), TaskError>> {
        self.request(|core, address, done| core.check_link_status(address, done))
    }

    pub(crate) fn get_file_auth_key(
        &mut self,
        credentials: FileCredentials,
    ) -> Slot<Result<AuthKey, FileError>> {
        self.request(|core, address, done| core.get_file_auth_key(address, credentials, done))
    }

    pub(crate) fn open_file(
        &mut self,
        file_name: &str,
        auth_key: AuthKey,
        permissions: Permissions,
        file_size: u32,
        file_mode: FileMode,
        max_block_size: u16,
    ) -> Slot<Result<OpenFile, FileError>> {
        let request = OpenFileRequest {
            file_name: file_name.to_string(),
            auth_key,
            file_size,
            file_mode,
            permissions,
            max_block_size,
        };
        self.request(|core, address, done| core.open_file(address, request, done))
    }

    pub(crate) fn write_file_block(
        &mut self,
        handle: FileHandle,
        block_number: BlockNumber,
        block_data: Vec<u8>,
    ) -> Slot<Result<(), FileError>> {
        self.request(|core, address, done| {
            core.write_file_block(address, handle, block_number, block_data, done)
        })
    }

    pub(crate) fn close_file(&mut self, handle: FileHandle) -> Slot<Result<(), FileError>> {
        self.request(|core, address, done| core.close_file(address, handle, done))
    }

    pub(crate) fn get_file_info(&mut self, file_path: &str) -> Slot<Result<FileInfo, FileError>> {
        let path = file_path.to_string();
        self.request(|core, address, done| core.get_file_info(address, path, done))
    }

    pub(crate) fn read_directory(
        &mut self,
        dir_path: &str,
        config: DirReadConfig,
        credentials: Option<FileCredentials>,
    ) -> Slot<Result<Vec<FileInfo>, FileError>> {
        let path = dir_path.to_string();
        self.request(|core, address, done| {
            core.read_directory(address, path, config, credentials, done)
        })
    }

    /// Read the file at `path` into `reader`, which is told how the read ends, then run the core
    /// until it waits; returns whether the core took the request
    pub(crate) fn read_file(
        &mut self,
        path: &str,
        config: FileReadConfig,
        reader: TestFileReader,
        credentials: Option<FileCredentials>,
    ) -> Result<(), Refused> {
        let admission = self.core.read_file(
            self.address,
            path.to_string(),
            config,
            credentials,
            Box::new(reader),
        );
        self.run_until_idle(&mut Progress::new("read_file"));
        admission
    }

    /// Make a request of the association with `submit`, then run the core until it waits
    fn request<T, F>(&mut self, submit: F) -> Slot<T>
    where
        T: 'static,
        F: FnOnce(&mut Core, EndpointAddress, TestSink<T>) -> Result<(), Refused>,
    {
        self.request_to(self.address, submit)
    }

    /// Make a request of the association with the outstation at `address` with `submit`, then run
    /// the core until it waits
    fn request_to<T, F>(&mut self, address: EndpointAddress, submit: F) -> Slot<T>
    where
        T: 'static,
        F: FnOnce(&mut Core, EndpointAddress, TestSink<T>) -> Result<(), Refused>,
    {
        let (done, slot) = TestSink::kept();
        // a refused request is completed at once, which its slot shows
        let _admission = submit(&mut self.core, address, done);
        self.run_until_idle(&mut Progress::new("request"));
        slot
    }

    // ---------- polls ----------

    /// Add a poll of `request` to the association, then run the core until it waits
    pub(crate) fn add_poll(&mut self, request: ReadRequest, period: Duration) -> PollId {
        self.try_add_poll(request, period).unwrap()
    }

    /// Like [`Self::add_poll`], returning why the core didn't add it
    pub(crate) fn try_add_poll(
        &mut self,
        request: ReadRequest,
        period: Duration,
    ) -> Result<PollId, PollErrorKind> {
        self.add_poll_to(self.address, request, period)
    }

    /// Add a poll of `request` to the association with the outstation at `address`, then run the
    /// core until it waits
    fn add_poll_to(
        &mut self,
        address: EndpointAddress,
        request: ReadRequest,
        period: Duration,
    ) -> Result<PollId, PollErrorKind> {
        let added = self
            .core
            .add_poll(address, request, Period::saturating(period), self.now());
        self.run_until_idle(&mut Progress::new("add_poll"));
        added
    }

    /// Demand the poll with `id`, then run the core until it waits
    pub(crate) fn demand_poll(&mut self, id: PollId) {
        self.core.demand_poll(id, self.now()).unwrap();
        self.run_until_idle(&mut Progress::new("demand_poll"));
    }

    /// Remove the poll with `id`, then run the core until it waits
    pub(crate) fn remove_poll(&mut self, id: PollId) {
        self.core.remove_poll(id).unwrap();
        self.run_until_idle(&mut Progress::new("remove_poll"));
    }

    // ---------- other associations ----------

    /// Add an association with the outstation at `address`, with `config` as it is, whose
    /// application is `app`, then run the core until it waits
    pub(crate) fn add_association(
        &mut self,
        address: EndpointAddress,
        config: AssociationConfig,
        app: TestApp,
    ) -> Result<(), AssociationErrorKind> {
        let added = self
            .core
            .add_association(fragment_addr(address), config, app, self.now())
            .map(|_| ());
        self.run_until_idle(&mut Progress::new("add_association"));
        added
    }

    /// Remove the association with the outstation at `address`, as the driver does when a handle
    /// asks, then run the core until it waits
    pub(crate) fn remove_association(&mut self, address: EndpointAddress) {
        // the driver has no use for the application either
        drop(self.core.remove_association(address));
        self.run_until_idle(&mut Progress::new("remove_association"));
    }

    /// The requests and polls of the association with the outstation at `address`, which the test
    /// added
    pub(crate) fn association(&mut self, address: EndpointAddress) -> OtherAssociation<'_> {
        OtherAssociation {
            harness: self,
            address,
        }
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

    /// Hand the core `response` as one fragment from the outstation at `source`, framed as the
    /// outstation would, then run it until it waits
    pub(crate) fn process_response_from(&mut self, source: EndpointAddress, response: &[u8]) {
        let frames = response_frames(source, &mut self.seq, response);
        self.receive(&frames);
    }

    /// Hand the core a link status reply from the outstation at `source`, then run it until it
    /// waits
    pub(crate) fn process_link_status_from(&mut self, source: EndpointAddress) {
        self.receive(&link_status_from(source));
    }

    /// Feed the core's read arm the link frames `frames`, handle the input they complete, then
    /// run the core until it waits
    fn receive(&mut self, frames: &[u8]) {
        // otherwise a request sent before the response it should wait for would look like one sent
        // after it
        assert_eq!(
            self.sent.front(),
            None,
            "examine what the master sent before it receives a response"
        );
        let mut progress = Progress::new("input");
        {
            let now = self.now();
            progress.poll_at(now.monotonic);
            let input = read_input(&mut self.core, now, frames).expect("the frames held no input");
            let mut future = pin!(input.handle(now));
            while poll_once(future.as_mut()).is_pending() {
                progress.poll_at(now.monotonic);
            }
        }
        self.run_until_idle(&mut progress);
    }

    // ---------- time ----------

    /// Move the test clock ahead by `duration`, polling the core at each deadline it returns on the
    /// way, as a driver sleeping until each deadline would. The core isn't polled at the end unless
    /// a deadline falls there, since a driver would still be asleep
    pub(crate) fn advance(&mut self, duration: Duration) {
        let mut progress = Progress::new("advance");
        let target = self.elapsed.saturating_add(duration);
        while !self.step(target, &mut progress) {}
    }

    /// Move the test clock one step toward `target`, the time since the clock started: to the
    /// core's next deadline if it's due by then, polling the core there, and otherwise to `target`,
    /// without polling it. Returns whether the clock reached `target` without polling, so a test
    /// can look at what each poll did on the way
    pub(crate) fn step_toward(&mut self, target: Duration) -> bool {
        self.step(target, &mut Progress::new("step_toward"))
    }

    fn step(&mut self, target: Duration, progress: &mut Progress) -> bool {
        let target_time = MonotonicTime::from_elapsed(target);
        match self.deadline.filter(|due| *due <= target_time) {
            Some(due) => {
                self.elapsed = self.elapsed.max(due.to_elapsed());
                self.run_until_idle(progress);
                false
            }
            None => {
                self.elapsed = self.elapsed.max(target);
                true
            }
        }
    }

    /// Move the test clock to the core's next deadline and run the core there, as a driver
    /// sleeping until it would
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

    /// Poll the core, recording each transmission and reporting each of its frames written at the
    /// time on the clock then, until the core waits for a deadline not yet due, or none
    fn run_until_idle(&mut self, progress: &mut Progress) {
        loop {
            let now = self.now();
            progress.poll_at(now.monotonic);
            match self.core.poll(now) {
                Output::Wait { deadline, .. } => {
                    if Progress::waits(deadline, now.monotonic) {
                        self.deadline = deadline;
                        return;
                    }
                }
                Output::Repoll(()) => {}
                Output::Transmit(tx) => {
                    let (to, sent) = write_transmission(tx, now);
                    self.sent.push_back(Transmission {
                        to,
                        at: self.elapsed,
                        sent,
                    });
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

    /// Expect `expected` sent now, then answer it with `response`
    pub(crate) fn expect_write_and_respond(&mut self, expected: &[u8], response: &[u8]) {
        self.expect_write(expected);
        self.process_response(response);
    }

    /// Hand the core `response`, then expect `expected` sent at once
    pub(crate) fn respond_and_expect(&mut self, response: &[u8], expected: &[u8]) {
        self.process_response(response);
        self.expect_write(expected);
    }

    // ---------- what the master sent ----------

    /// The next transmission the test hasn't looked at, to any outstation, if there is one
    pub(crate) fn next_transmission(&mut self) -> Option<Transmission> {
        self.sent.pop_front()
    }

    /// Expect the next transmission the test hasn't looked at to be `expected`, sent to the
    /// association's outstation at the time the test clock reads now. A request sent at an earlier
    /// deadline that a test moved the clock past fails as one sent late does
    pub(crate) fn expect_write(&mut self, expected: &[u8]) {
        self.expect_write_to(self.address, expected);
    }

    /// Like [`Self::expect_write`], sent to the outstation at `to`
    pub(crate) fn expect_write_to(&mut self, to: EndpointAddress, expected: &[u8]) {
        self.expect_sent(to, Sent::Fragment(expected.to_vec()));
    }

    /// Like [`Self::expect_write`], for a link status request
    pub(crate) fn expect_link_status_request(&mut self) {
        self.expect_sent(self.address, Sent::LinkStatusRequest);
    }

    /// Expect the next transmission the test hasn't looked at to be `sent` to `to`, now
    fn expect_sent(&mut self, to: EndpointAddress, sent: Sent) {
        let expected = Transmission {
            to,
            at: self.elapsed,
            sent,
        };
        assert_eq!(self.sent.pop_front(), Some(expected));
    }

    /// The master sent nothing the test hasn't looked at
    pub(crate) fn expect_nothing_sent(&mut self) {
        assert_eq!(self.sent.front(), None);
    }

    /// Run the core for `duration` and check that it sends nothing, not even a link status request,
    /// and makes no read or association callback meanwhile. Unlike the outstation harness's, it
    /// leaves callbacks made before it to the test
    pub(crate) fn expect_silence_for(&mut self, duration: Duration) {
        let callbacks = self.callbacks_received();
        self.advance(duration);
        self.expect_nothing_sent();
        assert_eq!(self.callbacks_received(), callbacks);
    }

    /// How many read and association callbacks the test hasn't popped yet
    fn callbacks_received(&self) -> (usize, usize) {
        (self.read_events.len(), self.assoc_events.len())
    }
}

/// How the master receives: a stream
pub(super) fn stream() -> ReceiveConfig {
    ReceiveConfig::stream(LinkConfig::test())
}

/// The link frames that carry `fragment` from the outstation at `source` to the master, numbered
/// from `seq`
pub(super) fn response_frames(
    source: EndpointAddress,
    seq: &mut TransportSequence,
    fragment: &[u8],
) -> Vec<u8> {
    let role = LinkRole::Outstation {
        self_address: false,
    };
    fragment_frames(role, source, MASTER, seq, fragment)
}

/// A link status reply from the outstation at `source` to the master
pub(super) fn link_status_from(source: EndpointAddress) -> Vec<u8> {
    // DIR clear, PRM clear, LINK_STATUS
    let control = ControlField::from(0x0B);
    test_data::header_only(Header::new(control, MASTER.wrap(), source.wrap()))
}

/// Poll `core` at `now`, which must have nothing to send, and feed its read arm `bytes`, read from
/// a stream as many at a time as it lends space for, until it yields input or has read them all
/// without any. Fails if the core replies to them or closes the session
pub(super) fn read_input<'a, A: MasterApplication, S: Completions>(
    core: &'a mut MasterCore<A, S>,
    now: Now,
    mut bytes: &[u8],
) -> Option<Input<'a, MasterCore<A, S>>> {
    let Output::Wait { mut read, .. } = core.poll(now) else {
        panic!("the master had something to send before the bytes arrived");
    };
    loop {
        read = match read.step() {
            ReadStep::Read(mut space) => {
                if bytes.is_empty() {
                    return None;
                }
                let count = space
                    .space()
                    .iter_mut()
                    .zip(bytes)
                    .map(|(dest, src)| *dest = *src)
                    .count();
                bytes = bytes.get(count..).unwrap_or_default();
                space.received(count, PhysAddr::NONE)
            }
            ReadStep::Input(input) => return Some(input),
            ReadStep::Reply(_) => panic!("unexpected link-layer reply"),
            ReadStep::Close(fault) => panic!("the master closed the session: {fault}"),
        };
    }
}

/// The link control field of each frame the master sends: DIR and PRM set, and the function of
/// unconfirmed user data or of a link status request
const UNCONFIRMED_USER_DATA: u8 = 0xC4;
const REQUEST_LINK_STATUS: u8 = 0xC9;

/// Write each frame of the transmission whose first frame `tx` offers at `now`, polling the core
/// at `now` for the frames after the first, as a driver writing them would, and return the
/// outstation the transmission went to and what its frames carry: a fragment collected from its
/// segments, or a link status request. Fails once there are more frames than the fragment the core
/// formatted can occupy
pub(super) fn write_transmission<A: MasterApplication, S: Completions>(
    mut tx: Transmit<'_, MasterCore<A, S>>,
    now: Now,
) -> (EndpointAddress, Sent) {
    let most = match tx.core().formatting().0 {
        Some((Some(len), _)) => div_ceil::<MAX_APP_BYTES_PER_FRAME>(len),
        // a link status request
        Some((None, _)) => 1,
        None => panic!("the master offered a frame of nothing it's sending"),
    };
    let mut to = None;
    let mut fragment = Vec::new();
    for count in 1..=most {
        let frame = tx.bytes().bytes.to_vec();
        let core = tx.written(now);
        let ended = core.is_none();
        let destination = EndpointAddress::raw(u16::from_le_bytes([frame[4], frame[5]]));
        assert_eq!(
            *to.get_or_insert(destination),
            destination,
            "the frames of a transmission went to different outstations"
        );
        match test_data::user_data(&frame) {
            None => {
                assert_eq!(frame.len(), LINK_HEADER_LENGTH);
                assert_eq!(frame[3], REQUEST_LINK_STATUS);
                assert_eq!(count, 1, "a link status request interrupted a fragment");
                assert!(ended, "a link status request didn't end its transmission");
                return (destination, Sent::LinkStatusRequest);
            }
            Some((header, data)) => {
                assert_eq!(frame[3], UNCONFIRMED_USER_DATA);
                assert_eq!(header.fir, count == 1, "FIR isn't on the first frame alone");
                assert_eq!(
                    ended, header.fin,
                    "FIN disagrees with the end of the transmission"
                );
                fragment.extend(data);
            }
        }
        let Some(core) = core else {
            return (destination, Sent::Fragment(fragment));
        };
        let Output::Transmit(next) = core.poll(now) else {
            panic!("the master stopped offering frames with a transmission partly written");
        };
        tx = next;
    }
    panic!("a transmission took more than the {most} frames its fragment occupies");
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

/// The requests and polls of one of the master's other associations
pub(crate) struct OtherAssociation<'a> {
    harness: &'a mut MasterHarness,
    address: EndpointAddress,
}

impl OtherAssociation<'_> {
    pub(crate) fn read(self, request: ReadRequest) -> Slot<Result<(), TaskError>> {
        self.harness
            .request_to(self.address, |core, address, done| {
                core.read(address, request, done)
            })
    }

    pub(crate) fn cold_restart(self) -> Slot<Result<Duration, TaskError>> {
        self.harness
            .request_to(self.address, |core, address, done| {
                core.cold_restart(address, done)
            })
    }

    pub(crate) fn check_link_status(self) -> Slot<Result<(), TaskError>> {
        self.harness
            .request_to(self.address, |core, address, done| {
                core.check_link_status(address, done)
            })
    }

    /// Add a poll of `request`, then run the core until it waits
    pub(crate) fn add_poll(self, request: ReadRequest, period: Duration) -> PollId {
        self.harness
            .add_poll_to(self.address, request, period)
            .unwrap()
    }
}
