// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A synchronous harness over [`Master`], run only through its entry points
//!
//! The test owns a [`TestMaster`], a core with one association, whose application is the tests'
//! [`TestApp`], and a [`MasterHarness`] borrows it for a session, as an I/O loop does. The harness
//! makes requests by calling the session's request methods, each with a sink whose result the test
//! reads from a [`Slot`]. Tests may add more associations and make requests of them through
//! [`MasterHarness::association`], and end the session, after which the next harness begins another.
//! After every step the
//! harness polls the session until the core waits, recording what the core transmits, in order,
//! with its destination and the time it was sent. So a test sees every request, confirm and completion a step causes as soon as the step
//! returns, and examines everything the master sent before the harness drops.
//!
//! The core transmits link frames, which the harness collects into the addressed application
//! fragment, or link status request, each transmission carries: the test sees one for each
//! transmission. The test hands the core response fragments and link status replies, which the
//! harness frames as the outstation would and gives the core's reads. Its steps run one I/O loop,
//! which polls the session and does the one thing each poll returns.
//!
//! Time is a test clock that starts at zero and moves only when a test advances it. The harness
//! reads it afresh for every call into the core, and polls the core only at the deadlines the core
//! returned, as an I/O loop sleeping until each one would. Examining what the master sent never
//! moves the clock, so a request sent early or late can't hide behind an implicit wait.
//!
//! A step fails when the core stops making progress: when it is polled more than
//! [`POLLS_PER_INSTANT`] times at one instant, not counting the polls for the frames after the
//! first of a transmission, which are bounded by the frames its formatted fragment occupies. A
//! deadline already due when the core returns it is polled at once, as an I/O loop would, so a core
//! that keeps returning one uses up that budget too. A step also fails when the core stops offering
//! frames with a transmission partly written, or when the end of a transmission that `commit`
//! reports disagrees with the frame's FIN. The harness also bounds the test's wall-clock time, for
//! a call that never returns.
//!
//! [`POLLS_PER_INSTANT`]: crate::util::test_support::POLLS_PER_INSTANT

use crate::link::LinkErrorMode;
use crate::master::AssociationError;
use crate::master::EmptyResponseFunction;
use crate::master::MasterSetup;
use crate::master::OpenMode;
use crate::master::PollError;
use alloc::collections::VecDeque;
use core::pin::pin;
use core::time::Duration;

use super::core::{Master, Session};
use crate::app::{BufferSize, Period, Permissions, Sequence, Timestamp};
use crate::decode::{AppDecodeLevel, DecodeLevel, LinkDecodeLevel, TransportDecodeLevel};
use crate::driver::token::{commit, Action, Input};
use crate::driver::PhysAddr;
use crate::link::constant::MAX_APP_BYTES_PER_FRAME;
use crate::link::error::{FrameError, LinkFault, ParseError};
use crate::link::header::{ControlField, Header};
use crate::link::{test_data, EndpointAddress, LinkRole};
use crate::master::association::AssociationConfig;
use crate::master::completion::Completions;
use crate::master::error::TaskErrorDetail;
use crate::master::poll::PollId;
use crate::master::tasks::file::open::OpenFileRequest;
use crate::master::test_fixtures::{Slot, TestCompletions, TestSink};
use crate::master::tests::harness::requests::{
    disable_unsol_request, empty_response, enable_unsol_request, integrity_poll_request,
};
use crate::master::tests::harness::{
    startup_events, AssocInfoEventQueue, ReadEvent, ReadEventHandler, ReadEventQueue, TestApp,
    TestFileReader, TestTime,
};
use crate::master::{
    AuthKey, BlockNumber, CommandError, CommandHeaders, CommandMode, DeadBandHeader,
    FileCredentials, FileError, FileHandle, FileInfo, FileReadConfig, MasterApplication,
    MasterConfig, OpenFile, ReadRequest, ReadType, Request, TaskError, TimeSyncError,
    TimeSyncProcedure,
};
use crate::transport::sequence::Sequence as TransportSequence;
use crate::util::clock::{MonotonicTime, Now};
use crate::util::div_ceil;
use crate::util::end::EndReason;
#[cfg(feature = "std")]
use crate::util::end::IoFault;
use crate::util::test_support::fragment_frames;
use crate::util::test_support::{
    feed, fill, is_reply, poll_once, FrameCollector, Progress, Sent, WallClockBound,
};

/// The address of the association's outstation
const OUTSTATION: EndpointAddress = EndpointAddress::raw(1024);

/// The master's link address
const MASTER: EndpointAddress = EndpointAddress::raw(1);

/// the decode level the core logs at: requests and responses in the most detail, frames not at all
const DECODE_LEVEL: DecodeLevel = DecodeLevel {
    application: AppDecodeLevel::ObjectValues,
    transport: TransportDecodeLevel::Nothing,
    link: LinkDecodeLevel::Nothing,
};

/// The wall time when the test clock starts, unlike the fixed system time [`TestTime::Fixed`]
/// reports
const WALL_EPOCH: Timestamp = Timestamp::new(1_600_000_000_000);

type TestCore = Master<TestApp, TestCompletions>;

/// A session of [`TestCore`]
type TestSession<'a> = Session<'a, TestApp, TestCompletions>;

/// A master with one association, whose application has the clock's system time, waiting a second
/// for each response whatever `config` says
pub(crate) fn create_association(config: AssociationConfig) -> TestMaster {
    create_association_with_time(config, TestTime::Clock)
}

/// Like [`create_association`], with the association's application telling the time as `time`
/// says
pub(crate) fn create_association_with_time(
    config: AssociationConfig,
    time: TestTime,
) -> TestMaster {
    let config = AssociationConfig {
        response_timeout: Period::from_secs(1),
        ..config
    };
    create_association_as_configured(config, time)
}

/// A master with one association with `config` as it is, including its response timeout, whose
/// application tells the time as `time` says
pub(crate) fn create_association_as_configured(
    config: AssociationConfig,
    time: TestTime,
) -> TestMaster {
    TestMaster::new(master(), config, TestApp::new().time(time))
}

/// A master with `master`'s settings and an association with `config`, as
/// [`create_association`] makes it
pub(crate) fn create_association_with_master(
    master: MasterConfig,
    config: AssociationConfig,
) -> TestMaster {
    let config = AssociationConfig {
        response_timeout: Period::from_secs(1),
        ..config
    };
    TestMaster::new(master, config, TestApp::new())
}

/// The master's settings: its address, and the smallest transmit buffer
pub(crate) fn master() -> MasterConfig {
    MasterConfig::new(MASTER).tx_buffer_size(BufferSize::min())
}

/// How a session can end, and the error its unfinished requests fail with: dropped, or ended for
/// each reason
pub(crate) fn session_ends() -> Vec<(Option<EndReason>, TaskErrorDetail)> {
    let link = LinkFault::from(ParseError::BadFrame(FrameError::BadHeaderCrc));
    #[cfg(feature = "std")]
    let io = IoFault::from(std::io::ErrorKind::ConnectionReset);
    vec![
        (None, TaskErrorDetail::Shutdown),
        (Some(EndReason::Disconnected), TaskErrorDetail::NoConnection),
        (Some(EndReason::Disabled), TaskErrorDetail::Disabled),
        (Some(EndReason::Shutdown), TaskErrorDetail::Shutdown),
        (Some(EndReason::Link(link)), TaskErrorDetail::Link(link)),
        #[cfg(feature = "std")]
        (Some(EndReason::Io(io)), TaskErrorDetail::Io(io)),
    ]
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
    Now::new(
        MonotonicTime::from_elapsed(elapsed),
        WALL_EPOCH.checked_add(elapsed),
    )
}

/// A master core with one association, which the test owns and a [`MasterHarness`] borrows
pub(crate) struct TestMaster {
    core: TestCore,
    /// the association's read callbacks
    read_events: ReadEventQueue,
    /// the association's diagnostic callbacks
    assoc_events: AssocInfoEventQueue,
    /// the time on the test clock, which goes on from one session to the next
    elapsed: Duration,
    /// bounds dropping the core as well as the test
    _bound: WallClockBound,
}

impl TestMaster {
    /// A core with `master`'s settings, built when the clock started, with an association with
    /// `config` whose application is `app`
    fn new(master: MasterConfig, config: AssociationConfig, app: TestApp) -> Self {
        let bound = WallClockBound::new();
        let read_events = app.read_events();
        let assoc_events = app.assoc_events();
        let start = at(Duration::ZERO).monotonic;
        let mut core = stream_master(&master);
        core.manage().set_decode_level(DECODE_LEVEL);
        core.manage()
            .add_association(OUTSTATION, PhysAddr::NONE, config, app, start)
            .unwrap();
        Self {
            core,
            read_events,
            assoc_events,
            elapsed: Duration::ZERO,
            _bound: bound,
        }
    }

    /// The harness of a session begun now on the test clock, which starts at zero and goes on
    /// from the last harness's time, run until it waits, so whatever the master sends at startup
    /// is there to expect
    pub(crate) fn begin(&mut self) -> MasterHarness<'_> {
        let session = self.core.begin_session(None);
        let mut harness = MasterHarness {
            session: Some(session),
            read_events: self.read_events.clone(),
            assoc_events: self.assoc_events.clone(),
            address: OUTSTATION,
            seq: TransportSequence::default(),
            elapsed: &mut self.elapsed,
            deadline: None,
            sent: VecDeque::new(),
        };
        harness.run_until_idle(&mut Progress::new("begin"));
        harness
    }

    /// The harness of a session begun as [`Self::begin`] begins it, whose association finished
    /// the default startup, which [`MasterHarness::startup_procedure`] answers; checks the
    /// callbacks startup made, in order, and examines them, so the test sees only what follows.
    /// Returns the sequence of the association's next request
    pub(crate) fn started(&mut self) -> (MasterHarness<'_>, Sequence) {
        let mut harness = self.begin();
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
}

/// A session of a [`TestMaster`] and its test clock
pub(crate) struct MasterHarness<'a> {
    /// the session, until a step ends it
    session: Option<TestSession<'a>>,
    /// the association's read callbacks, and the action its read handler ends each fragment with
    pub(crate) read_events: ReadEventQueue,
    /// the association's diagnostic callbacks
    pub(crate) assoc_events: AssocInfoEventQueue,
    /// the association's outstation
    address: EndpointAddress,
    /// the transport sequence of the frames that carry the responses
    seq: TransportSequence,
    /// the time on the test clock
    elapsed: &'a mut Duration,
    /// the deadline the core returned when it last waited
    deadline: Option<MonotonicTime>,
    /// what the core transmitted that the test hasn't looked at yet, oldest first
    sent: VecDeque<Transmission>,
}

impl<'a> MasterHarness<'a> {
    // ---------- requests of the association ----------

    pub(crate) fn read(&mut self, request: ReadRequest) -> Slot<Result<(), TaskError>> {
        self.request(|core, address, done| core.read(address, request, done))
    }

    /// Read with `reader`, which receives the response instead of the association's handler
    pub(crate) fn read_with(
        &mut self,
        request: ReadRequest,
        reader: ReadEventHandler,
    ) -> Slot<Result<Box<ReadEventHandler>, TaskError>> {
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

    /// Make a command that completes once it's written, then poll the core once and drop the
    /// transmission it offers before writing any of it, as an I/O loop whose write was cut short
    /// before its first byte
    pub(crate) fn operate_no_ack_unwritten(
        &mut self,
        headers: CommandHeaders,
    ) -> Slot<Result<(), TaskError>> {
        let (done, slot) = TestSink::kept();
        let (address, now) = (self.address, self.now());
        let session = self.session();
        let _admission = session.operate_no_ack(address, headers, done);
        let Action::Transmit { .. } = session.poll(now) else {
            panic!("expected the command");
        };
        slot
    }

    /// Poll the core once, expecting it to offer a transmission, and call `offered` while it's
    /// offered but not yet written; then write it, recording it as [`Self::run`] does, and run the
    /// core until it waits
    pub(crate) fn write_offered_after<F: FnOnce()>(&mut self, offered: F) {
        let now = self.now();
        let Action::Transmit { .. } = self.session().poll(now) else {
            panic!("expected a transmission");
        };
        offered();
        // the next poll offers the same frame again
        let (to, sent) = write_transmission(self.session(), now);
        self.sent.push_back(Transmission {
            to,
            at: self.elapsed(),
            sent,
        });
        self.run_until_idle(&mut Progress::new("write_offered_after"));
    }

    /// Poll the core once and drop the transmission it offers before writing any of it, as an I/O
    /// loop whose write was cut short before its first byte, returning the frame it offered
    pub(crate) fn offer_unwritten(&mut self) -> Vec<u8> {
        let now = self.now();
        let Action::Transmit { tx, .. } = self.session().poll(now) else {
            panic!("expected a transmission");
        };
        tx.chunk().bytes.to_vec()
    }

    /// Remove the association with the outstation at `address` and add another there with
    /// `config` and `app`, with no poll in between, as an I/O loop that takes both handle messages
    /// at once, then run the core until it waits
    pub(crate) fn replace_association(
        &mut self,
        address: EndpointAddress,
        config: AssociationConfig,
        app: TestApp,
    ) {
        let now = self.now().monotonic;
        let session = self.session();
        drop(session.manage().remove_association(address));
        let added = session
            .manage()
            .add_association(address, PhysAddr::NONE, config, app, now)
            .map(|_| ());
        assert_eq!(added, Ok(()));
        self.run_until_idle(&mut Progress::new("replace_association"));
    }

    pub(crate) fn synchronize_time(
        &mut self,
        procedure: TimeSyncProcedure,
    ) -> Slot<Result<(), TimeSyncError>> {
        self.request(|core, address, done| core.synchronize_time(address, procedure, done))
    }

    pub(crate) fn send_and_expect_empty_response(
        &mut self,
        function: EmptyResponseFunction,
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
        file_mode: OpenMode,
        max_block_size: u16,
    ) -> Slot<Result<OpenFile, FileError>> {
        let request = OpenFileRequest::new(file_name.to_string(), file_mode)
            .auth_key(auth_key)
            .file_size(file_size)
            .permissions(permissions)
            .max_block_size(max_block_size);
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
        config: FileReadConfig,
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
    ) -> Result<(), TaskError> {
        let address = self.address;
        let admission = self.session().read_file(
            address,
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
        F: FnOnce(&mut TestSession<'a>, EndpointAddress, TestSink<T>) -> Result<(), TaskError>,
    {
        self.request_to(self.address, submit)
    }

    /// Make a request of the association with the outstation at `address` with `submit`, then run
    /// the core until it waits
    fn request_to<T, F>(&mut self, address: EndpointAddress, submit: F) -> Slot<T>
    where
        T: 'static,
        F: FnOnce(&mut TestSession<'a>, EndpointAddress, TestSink<T>) -> Result<(), TaskError>,
    {
        let (done, slot) = TestSink::kept();
        // a refused request is completed at once, which its slot shows
        let _admission = submit(self.session(), address, done);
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
    ) -> Result<PollId, PollError> {
        self.add_poll_to(self.address, request, period)
    }

    /// Add a poll of `request` to the association with the outstation at `address`, then run the
    /// core until it waits
    fn add_poll_to(
        &mut self,
        address: EndpointAddress,
        request: ReadRequest,
        period: Duration,
    ) -> Result<PollId, PollError> {
        let now = self.now().monotonic;
        let added =
            self.session()
                .manage()
                .add_poll(address, request, Period::saturating(period), now);
        self.run_until_idle(&mut Progress::new("add_poll"));
        added
    }

    /// Demand the poll with `id`, then run the core until it waits
    pub(crate) fn demand_poll(&mut self, id: PollId) {
        self.session().manage().demand_poll(id).unwrap();
        self.run_until_idle(&mut Progress::new("demand_poll"));
    }

    /// Remove the poll with `id`, then run the core until it waits
    pub(crate) fn remove_poll(&mut self, id: PollId) {
        self.session().manage().remove_poll(id).unwrap();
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
    ) -> Result<(), AssociationError> {
        let now = self.now().monotonic;
        let added = self
            .session()
            .manage()
            .add_association(address, PhysAddr::NONE, config, app, now)
            .map(|_| ());
        self.run_until_idle(&mut Progress::new("add_association"));
        added
    }

    /// Remove the association with the outstation at `address`, as the I/O loop does when a handle
    /// asks, then run the core until it waits
    pub(crate) fn remove_association(&mut self, address: EndpointAddress) {
        // the I/O loop has no use for the application either
        drop(self.session().manage().remove_association(address));
        self.run_until_idle(&mut Progress::new("remove_association"));
    }

    /// Remove the association with the outstation at `address` without running the core
    /// afterwards
    pub(crate) fn remove_association_without_running(&mut self, address: EndpointAddress) {
        drop(self.session().manage().remove_association(address));
    }

    /// Run the core until it waits, as an I/O loop does after a handle message
    pub(crate) fn run(&mut self) {
        self.run_until_idle(&mut Progress::new("run"));
    }

    /// The requests and polls of the association with the outstation at `address`, which the test
    /// added
    pub(crate) fn association(&mut self, address: EndpointAddress) -> OtherAssociation<'_, 'a> {
        OtherAssociation {
            harness: self,
            address,
        }
    }

    // ---------- steps ----------

    /// End the session for `reason`, as the I/O loop does when communication is disabled or the
    /// connection is lost. What the session's end fails stays for the test to examine
    pub(crate) fn end_session(&mut self, reason: EndReason) {
        self.take_session().end(reason);
    }

    /// The session, which leaves nothing for the harness to poll
    fn take_session(&mut self) -> TestSession<'a> {
        self.deadline = None;
        self.session.take().expect("no session is open")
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

    /// Hand the core `response` from the association's outstation, and handle it, without running
    /// the core afterwards: what the response leads to is staged for the next poll
    pub(crate) fn process_response_without_running(&mut self, response: &[u8]) {
        self.process_response_from_without_running(self.address, response);
    }

    /// Hand the core `response` from the outstation at `source`, and handle it, without running
    /// the core afterwards
    pub(crate) fn process_response_from_without_running(
        &mut self,
        source: EndpointAddress,
        response: &[u8],
    ) {
        let frames = response_frames(source, &mut self.seq, response);
        let now = self.now();
        let input = feed(self.session(), now, &frames, PhysAddr::NONE).expect("the response");
        let mut future = pin!(input.handle(now));
        assert!(poll_once(future.as_mut()).is_ready());
    }

    /// Hand the core a link status reply from the outstation at `source`, then run it until it
    /// waits
    pub(crate) fn process_link_status_from(&mut self, source: EndpointAddress) {
        self.receive(&link_status_from(source));
    }

    /// Give the core's reads `bytes` from `source`, as many at a time as it lends space for,
    /// writing each link-layer reply it owes and handling each input they complete, until the
    /// core waits with all of them read. Returns each reply with where it went. Unlike the other steps, the bytes need not
    /// complete a fragment, nor come from the association's outstation
    pub(crate) fn receive_raw(
        &mut self,
        bytes: &[u8],
        source: PhysAddr,
    ) -> Vec<(Vec<u8>, PhysAddr)> {
        self.feed_bytes(bytes, source, "receive_raw").0
    }

    /// The steps of [`Self::receive_raw`], returning the replies and how many inputs the bytes
    /// completed
    fn feed_bytes(
        &mut self,
        bytes: &[u8],
        source: PhysAddr,
        step: &'static str,
    ) -> (Vec<(Vec<u8>, PhysAddr)>, usize) {
        // otherwise a request sent before the response it should wait for would look like one sent
        // after it
        assert_eq!(
            self.sent.front(),
            None,
            "examine what the master sent before it receives a response"
        );
        self.io_loop(bytes, source, &mut Progress::new(step))
    }

    /// Log at `level` from now on
    pub(crate) fn set_decode_level(&mut self, level: DecodeLevel) {
        self.session().manage().set_decode_level(level);
    }

    /// Give the core's reads the link frames `frames`, which must complete input and owe no
    /// link-layer reply, handling the input and running the core until it waits
    fn receive(&mut self, frames: &[u8]) {
        let (replies, inputs) = self.feed_bytes(frames, PhysAddr::NONE, "input");
        assert_eq!(replies, [], "unexpected link-layer reply");
        assert!(inputs > 0, "the frames held no input");
    }

    // ---------- time ----------

    /// Move the test clock ahead by `duration`, polling the core at each deadline it returns on the
    /// way, as an I/O loop sleeping until each deadline would. The core isn't polled at the end
    /// unless a deadline falls there, since an I/O loop would still be asleep
    pub(crate) fn advance(&mut self, duration: Duration) {
        let mut progress = Progress::new("advance");
        let target = self.elapsed().saturating_add(duration);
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
                *self.elapsed = self.elapsed().max(due.to_elapsed());
                self.run_until_idle(progress);
                false
            }
            None => {
                *self.elapsed = self.elapsed().max(target);
                true
            }
        }
    }

    /// Move the test clock to the core's next deadline and run the core there, as an I/O loop
    /// sleeping until it would
    pub(crate) fn advance_to_next_deadline(&mut self) {
        let due = self.deadline.expect("the master waits without a deadline");
        self.advance(due.to_elapsed().saturating_sub(self.elapsed()));
    }

    /// The deadline the core returned when it last waited
    pub(crate) fn deadline(&self) -> Option<MonotonicTime> {
        self.deadline
    }

    /// How far the test clock has moved since the harness started
    pub(crate) fn elapsed(&self) -> Duration {
        *self.elapsed
    }

    fn now(&self) -> Now {
        at(self.elapsed())
    }

    /// Poll the session, recording each transmission and reporting each of its frames written at
    /// the time on the clock then, until the core waits for a deadline not yet due, or none.
    /// Without a session, there is nothing to poll or wait for
    fn run_until_idle(&mut self, progress: &mut Progress) {
        let (replies, inputs) = self.io_loop(&[], PhysAddr::NONE, progress);
        assert_eq!(
            (replies.as_slice(), inputs),
            ([].as_slice(), 0),
            "the master held frames it hadn't processed"
        );
    }

    /// The I/O loop: poll the session and do the one thing it returns, until the core waits, with
    /// every byte of `bytes` read, for a deadline not yet due, or none. A read takes as many of
    /// `bytes`, from `source`, as the core lends space for. A link-layer reply is written and
    /// returned with where it went, and input is handled and counted. A transmission is recorded
    /// with each of its frames reported written at the time on the clock then; one that comes
    /// before the first of `bytes` is read fails the step, since it would look like one sent
    /// after them. Without a session, there is nothing to poll or wait for
    fn io_loop(
        &mut self,
        mut bytes: &[u8],
        source: PhysAddr,
        progress: &mut Progress,
    ) -> (Vec<(Vec<u8>, PhysAddr)>, usize) {
        // whether the core may act on its own: once it has read some of the bytes, if any
        let mut free = bytes.is_empty();
        let mut replies = Vec::new();
        let mut inputs = 0_usize;
        loop {
            let now = self.now();
            let Some(session) = &mut self.session else {
                self.deadline = None;
                return (replies, inputs);
            };
            match session.poll(now) {
                Action::Wait { read, deadline, .. } => {
                    if bytes.is_empty() {
                        progress.poll_at(now.monotonic);
                        if Progress::waits(deadline, now.monotonic) {
                            self.deadline = deadline;
                            return (replies, inputs);
                        }
                    } else {
                        let count = fill(read, bytes, source);
                        bytes = bytes.get(count..).unwrap_or_default();
                        free = true;
                    }
                }
                Action::Transmit { tx, .. } => {
                    let chunk = tx.chunk();
                    if is_reply(chunk.bytes()) {
                        replies.push((chunk.bytes().to_vec(), chunk.destination()));
                        assert!(!commit(tx, now), "a reply ends its write");
                    } else {
                        assert!(
                            free,
                            "the master had something to send before the bytes arrived"
                        );
                        progress.poll_at(now.monotonic);
                        // the next poll offers the same frame again
                        let (to, sent) = write_transmission(self.session(), now);
                        self.sent.push_back(Transmission {
                            to,
                            at: *self.elapsed,
                            sent,
                        });
                    }
                }
                Action::Input { input, .. } => {
                    // counted, so input that stays ready after it's handled fails the step
                    progress.poll_at(now.monotonic);
                    inputs = inputs.saturating_add(1);
                    let mut future = pin!(input.handle(now));
                    while poll_once(future.as_mut()).is_pending() {
                        progress.poll_at(now.monotonic);
                    }
                }
                Action::Close { fault, .. } => panic!("the core closed the session: {fault}"),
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
            at: self.elapsed(),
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

    /// The session, which must be open
    fn session(&mut self) -> &mut TestSession<'a> {
        self.session.as_mut().expect("no session is open")
    }
}

/// A master on a stream with `config`, closing on a malformed frame, with no associations
pub(super) fn stream_master<A: MasterApplication, S: Completions>(
    config: &MasterConfig,
) -> Master<A, S> {
    Master::stream(config, MasterSetup::new(), LinkErrorMode::Close)
}

/// The link frames that carry `fragment` from the outstation at `source` to the master, numbered
/// from `seq`
pub(crate) fn response_frames(
    source: EndpointAddress,
    seq: &mut TransportSequence,
    fragment: &[u8],
) -> Vec<u8> {
    fragment_frames(LinkRole::Outstation, source, MASTER, seq, fragment)
}

/// A link status reply from the outstation at `source` to the master
pub(crate) fn link_status_from(source: EndpointAddress) -> Vec<u8> {
    // DIR clear, PRM clear, LINK_STATUS
    let control = ControlField::from(0x0B);
    test_data::header_only(Header::new(control, MASTER.wrap(), source.wrap()))
}

/// REQUEST_LINK_STATUS from the outstation at `source` to the master
pub(crate) fn link_status_request_from(source: EndpointAddress) -> Vec<u8> {
    // DIR clear, PRM set, REQUEST_LINK_STATUS
    let control = ControlField::from(0x49);
    test_data::header_only(Header::new(control, MASTER.wrap(), source.wrap()))
}

/// Poll `session` at `now`, which must have nothing to send, giving its reads `bytes` from a
/// stream, until it has input or has read them all without any
pub(super) fn read_input<'a, A: MasterApplication, S: Completions>(
    session: &'a mut Session<'_, A, S>,
    now: Now,
    bytes: &[u8],
) -> Option<Input<'a, Master<A, S>>> {
    feed(session, now, bytes, PhysAddr::NONE)
}

/// Write each frame of the transmission `session` offers at `now`, polling it at `now` for each
/// as an I/O loop writing them would, and return the outstation the transmission went to and what
/// its frames carry: a fragment collected from its segments, or a link status request. Fails once
/// there are more frames than the fragment the core formatted can occupy
pub(super) fn write_transmission<A: MasterApplication, S: Completions>(
    session: &mut Session<'_, A, S>,
    now: Now,
) -> (EndpointAddress, Sent) {
    let mut collector = None;
    loop {
        let Action::Transmit { tx, .. } = session.poll(now) else {
            panic!("the master stopped offering frames with a transmission partly written");
        };
        let frames = collector.get_or_insert_with(|| {
            let most = match tx.core().formatting().0 {
                Some((Some(len), _)) => div_ceil::<MAX_APP_BYTES_PER_FRAME>(len),
                // a link status request
                Some((None, _)) => 1,
                None => panic!("the master offered a frame of nothing it's sending"),
            };
            FrameCollector::new(LinkRole::Master, most)
        });
        let frame = tx.chunk().bytes.to_vec();
        let ended = !commit(tx, now);
        if let Some(transmission) = frames.collect(&frame, ended) {
            return transmission;
        }
    }
}

/// A test examines everything the master sent, unless it already failed
impl Drop for MasterHarness<'_> {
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
pub(crate) struct OtherAssociation<'h, 'a> {
    harness: &'h mut MasterHarness<'a>,
    address: EndpointAddress,
}

impl OtherAssociation<'_, '_> {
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
