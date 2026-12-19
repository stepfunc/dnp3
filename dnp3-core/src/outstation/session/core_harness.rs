// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A synchronous harness over [`Outstation`], run only through its entry points
//!
//! The test owns a [`TestOutstation`], a core with one or more outstations, each with the tests'
//! mock application, and a [`CoreHarness`] holds the [`Session`] it begins, as an I/O loop does.
//! Dropping the harness drops the session, which ends it, after which the next harness begins
//! another. Most tests build a channel of one outstation, which the harness's single-outstation
//! methods act on; the methods that name an address serve channels of several.
//!
//! The harness frames each request fragment into link frames from the master and gives them to the
//! core's reads, as an I/O loop reading them would, and records what the core transmits in
//! order, collecting the frames of each response into its fragment. Every step runs one I/O loop,
//! which polls the core and does the one thing each poll returns, until the core waits, so a test
//! sees every response and callback a step causes as soon as the step returns. A test examines each response before it sends the next request, and everything
//! the outstation sent and every callback it made before the harness drops.
//!
//! Time is the harness's test clock, which every outstation's mock application shares. It moves
//! only when a test advances it, or when a control callback with a delay advances it the way a
//! slow application would use up time. The
//! harness reads it afresh for every call into the core, and polls the core only at the deadlines
//! the core returned, as an I/O loop sleeping until each one would.
//!
//! A test can also feed raw link frames from any source to any destination, such as a request from
//! another master or a link status request, which the harness feeds as they are, writing each
//! link-layer reply the core owes and recording it with where it went, and it records the link
//! address each transmission came from and went to, and where its bytes went.
//!
//! A step fails when the core stops making progress: when it is polled more than
//! [`POLLS_PER_INSTANT`] times at one instant, not counting the polls for the frames after the
//! first of a response, which are bounded by the most frames a response of the configured sizes
//! needs. A deadline already due when the core returns it is polled at once, as an I/O loop would,
//! so a core that keeps returning one uses up that budget too. A step also fails when the core
//! waits with a response partly sent, or writes a frame the [`FrameCollector`] rejects, such as one
//! whose FIN disagrees with the end of the transmission that `written` reports. The harness also
//! bounds the test's wall-clock time, for a call that never returns.
//!
//! [`POLLS_PER_INSTANT`]: crate::util::test_support::POLLS_PER_INSTANT

use alloc::collections::VecDeque;
use core::ops::Range;
use core::pin::pin;
use core::time::Duration;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use super::core::{Outstation, Session};
use crate::app::control::CommandStatus;
use crate::decode::{AppDecodeLevel, DecodeLevel, LinkDecodeLevel, TransportDecodeLevel};
use crate::driver::token::{commit, Action, Input};
use crate::driver::PhysAddr;
use crate::link::constant::MAX_APP_BYTES_PER_FRAME;
use crate::link::header::BroadcastConfirmMode;
use crate::link::{EndpointAddress, LinkErrorMode, LinkRole};
use crate::outstation::config::{ChannelConfig, OutstationConfig, OutstationTransport};
use crate::outstation::database::{Database, DatabaseAccess, DatabaseConfig};
use crate::outstation::setup::OutstationSetup;
use crate::outstation::tests::harness::{
    add_binary_event, confirm, default_database, empty_response, event_handlers, g2v1_events, iin1,
    null_unsolicited, unsolicited, unsolicited_confirm, ApplicationData, ControlStatuses, Event,
    EventReceiver, MockOutstationApplication, Remaining, TestClock, ENABLE_UNSOLICITED_SEQ_0,
};
use crate::outstation::traits::OutstationApplication;
use crate::transport::sequence::Sequence;
use crate::transport::writer::fragment_frames;
use crate::transport::FragmentAddr;
use crate::util::clock::{MonotonicTime, Now};
use crate::util::div_ceil;
use crate::util::test_support::{
    feed, fill, is_reply, poll_once, FrameCollector, Progress, Sent, WallClockBound,
};

/// the decode level the core logs at: requests and responses in the most detail, frames not at all
const DECODE_LEVEL: DecodeLevel = DecodeLevel {
    application: AppDecodeLevel::ObjectValues,
    transport: TransportDecodeLevel::Nothing,
    link: LinkDecodeLevel::Nothing,
};

/// An outstation channel with the mock application of each outstation, their databases and the
/// test clock, which the test owns and a [`CoreHarness`] borrows for each session
pub(crate) struct TestOutstation {
    core: Outstation<MockOutstationApplication, Database>,
    clock: TestClock,
    /// the outstations, in the order they were added
    stations: Vec<TestStation>,
    /// where the requests come from: the first outstation's configured master
    source: FragmentAddr,
    /// the most frames a response of the largest configured size needs
    response_frames: usize,
    /// declared last, so it also bounds dropping the core
    _bound: WallClockBound,
}

/// One outstation of a [`TestOutstation`]: its address, the settings of its mock application, and
/// the callbacks that application made
pub(crate) struct TestStation {
    address: EndpointAddress,
    application_data: Arc<Mutex<ApplicationData>>,
    control_statuses: ControlStatuses,
    requests_from_idle: Arc<AtomicBool>,
    events: EventReceiver,
}

/// The settings of a channel of one outstation: an [`OutstationConfig`] alone is one on a channel
/// with the default settings
#[derive(Copy, Clone)]
pub(crate) struct ChannelOfOne {
    pub(crate) channel: ChannelConfig,
    pub(crate) outstation: OutstationConfig,
}

impl From<OutstationConfig> for ChannelOfOne {
    fn from(outstation: OutstationConfig) -> Self {
        Self {
            channel: ChannelConfig::default(),
            outstation,
        }
    }
}

impl TestOutstation {
    /// An outstation with the default database
    pub(crate) fn new<C: Into<ChannelOfOne>>(config: C) -> Self {
        Self::with_database(config, default_database())
    }

    /// An outstation with a database configured by `database`
    pub(crate) fn with_database<C: Into<ChannelOfOne>>(
        config: C,
        database: DatabaseConfig,
    ) -> Self {
        Self::build(config.into(), database, DECODE_LEVEL, |_| {})
    }

    /// An outstation that logs at `level` from the start
    pub(crate) fn logging<C: Into<ChannelOfOne>>(config: C, level: DecodeLevel) -> Self {
        Self::build(config.into(), default_database(), level, |_| {})
    }

    /// An outstation whose mock application `setup` configures before the first session begins,
    /// so that what the outstation sends at startup already reflects it
    pub(crate) fn with_application<C: Into<ChannelOfOne>, F: FnOnce(&mut ApplicationData)>(
        config: C,
        setup: F,
    ) -> Self {
        Self::build(config.into(), default_database(), DECODE_LEVEL, setup)
    }

    /// A channel of one outstation, whose mock application `setup` configures, on a stream
    fn build<F: FnOnce(&mut ApplicationData)>(
        config: ChannelOfOne,
        database: DatabaseConfig,
        level: DecodeLevel,
        setup: F,
    ) -> Self {
        let transport = OutstationTransport::stream(LinkErrorMode::Close);
        let mut outstation =
            Self::with_outstations(config.channel, transport, &[(config.outstation, database)]);
        outstation.core.manage().set_decode_level(level);
        setup(&mut outstation.stations[0].application_data.lock().unwrap());
        outstation
    }

    /// A channel with `channel`'s settings of the `stations`, in that order, each with its
    /// configuration and database, over `transport`, built when the test clock starts, with no
    /// session yet. Requests come from the first outstation's configured master
    pub(crate) fn with_outstations(
        channel: ChannelConfig,
        transport: OutstationTransport,
        stations: &[(OutstationConfig, DatabaseConfig)],
    ) -> Self {
        let bound = WallClockBound::new();
        let start = MonotonicTime::from_elapsed(Duration::ZERO);
        let clock = Arc::new(Mutex::new(start));
        let mut setup = OutstationSetup::new();
        let mut added = Vec::new();
        for (config, database) in stations {
            let (sender, events) = event_handlers();
            let (settings, application) = MockOutstationApplication::create(sender, clock.clone());
            setup
                .add_outstation(*config, Database::new(*database), application)
                .unwrap();
            added.push(TestStation {
                address: config.session.outstation_address,
                application_data: settings.data,
                control_statuses: settings.statuses,
                requests_from_idle: settings.requests_from_idle,
                events,
            });
        }
        let mut core = Outstation::new(&channel, setup, transport, start);
        core.manage().set_decode_level(DECODE_LEVEL);
        let largest = stations
            .iter()
            .map(|(config, _)| {
                config
                    .session
                    .solicited_buffer_size
                    .value()
                    .max(config.unsolicited_buffer_size.value())
            })
            .max()
            .unwrap_or_default();
        let master = stations
            .first()
            .map_or(EndpointAddress::raw(1), |x| x.0.session.master_address);

        Self {
            core,
            clock,
            stations: added,
            source: FragmentAddr {
                link: master,
                phys: PhysAddr::NONE,
            },
            response_frames: div_ceil::<MAX_APP_BYTES_PER_FRAME>(largest),
            _bound: bound,
        }
    }

    /// The harness of a session begun now on the test clock, which goes on from the last session's
    /// time, run until it waits, so whatever the outstation sends at startup is there to expect.
    /// Dropping the harness ends the session, as a lost connection does
    pub(crate) fn begin(&mut self) -> CoreHarness<'_> {
        self.begin_session(None)
    }

    /// The harness of a session with `master`, overriding each outstation's configured master,
    /// begun as [`Self::begin`] begins it. Requests come from `master`
    pub(crate) fn begin_with_master(&mut self, master: u16) -> CoreHarness<'_> {
        self.begin_session(Some(EndpointAddress::raw(master)))
    }

    fn begin_session(&mut self, master: Option<EndpointAddress>) -> CoreHarness<'_> {
        let source = FragmentAddr {
            link: master.unwrap_or(self.source.link),
            ..self.source
        };
        let mut harness = CoreHarness {
            session: Some(self.core.begin_session(master)),
            // a channel of no outstations has no settings to change
            application_data: self.stations.first().map_or_else(
                || Arc::new(Mutex::new(ApplicationData::new())),
                |x| x.application_data.clone(),
            ),
            clock: &self.clock,
            stations: &mut self.stations,
            source,
            seq: Sequence::default(),
            sent: VecDeque::new(),
            pending: Vec::new(),
            tx_seq: Sequence::default(),
            replies: VecDeque::new(),
            frames: FrameCollector::new(LinkRole::Outstation, self.response_frames),
            deadline: None,
        };
        harness.run_until_idle(&mut Progress::new("begin"));
        harness
    }

    /// The harness of a session begun as [`Self::begin`] begins it, of an outstation configured
    /// for unsolicited responses, after confirming its null unsolicited response and enabling
    /// unsolicited responses for classes 1, 2 and 3
    pub(crate) fn begin_unsolicited(&mut self) -> CoreHarness<'_> {
        let mut harness = self.begin();
        harness.confirm_null_unsolicited();
        harness.enable_unsolicited();
        harness
    }
}

/// What the core transmitted: a response or a link status request
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Transmitted {
    /// the link address its frames came from
    pub(crate) source: EndpointAddress,
    /// the link address they went to
    pub(crate) destination: EndpointAddress,
    /// where their bytes went
    pub(crate) phys: PhysAddr,
    /// what they carried
    pub(crate) sent: Sent,
    /// the frames
    pub(crate) frames: Vec<u8>,
    /// how far the test clock had moved when its last frame was written
    pub(crate) at: Duration,
}

impl Transmitted {
    /// The response it carried, which must be one
    pub(crate) fn response(self) -> Vec<u8> {
        match self.sent {
            Sent::Fragment(bytes) => bytes,
            x => panic!("expected a response, but the outstation sent {x:?}"),
        }
    }
}

/// The source and destination of the frames of the transmission being collected
#[derive(Copy, Clone, PartialEq, Debug)]
struct Route {
    source: EndpointAddress,
    phys: PhysAddr,
}

/// A session of a [`TestOutstation`] and its test clock
pub(crate) struct CoreHarness<'a> {
    /// the session, which ends when the harness drops, before its final checks, so they see what
    /// its end did
    session: Option<Session<'a, MockOutstationApplication, Database>>,
    /// the settings of the first outstation's application: the only outstation's, outside tests
    /// of channels of several
    pub(crate) application_data: Arc<Mutex<ApplicationData>>,
    clock: &'a TestClock,
    stations: &'a mut [TestStation],
    /// where the requests come from
    source: FragmentAddr,
    /// the transport sequence of the requests' frames
    seq: Sequence,
    /// what the core transmitted that the test hasn't looked at yet, oldest first
    sent: VecDeque<Transmitted>,
    /// the frames of the transmission being collected, and where they came from and went
    pending: Vec<(Route, Vec<u8>)>,
    /// the transport sequence the next response frame takes, whatever its destination or source,
    /// counted apart from the core's writer
    tx_seq: Sequence,
    /// the link-layer replies the core wrote to raw frames that the test hasn't looked at yet, and
    /// where each went, oldest first
    replies: VecDeque<(Vec<u8>, PhysAddr)>,
    /// collects the frames of each transmission, of up to the most frames a response of the
    /// largest configured size needs
    frames: FrameCollector,
    /// the deadline the core returned when it last waited
    deadline: Option<MonotonicTime>,
}

/// The link frames that carry `fragment` from the master at `source` to `destination`, as
/// unconfirmed user data numbered from `seq`
pub(crate) fn request_frames(
    source: EndpointAddress,
    destination: EndpointAddress,
    seq: &mut Sequence,
    fragment: &[u8],
) -> Vec<u8> {
    fragment_frames(LinkRole::Master, source, destination, seq, fragment)
}

/// Poll `session` at `now`, which must have nothing to send, giving its reads `bytes` from
/// `source`, until it has input or has read them all without any
pub(crate) fn read_input<'a, A: OutstationApplication, D: DatabaseAccess>(
    session: &'a mut Session<'_, A, D>,
    now: Now,
    bytes: &[u8],
    source: PhysAddr,
) -> Option<Input<'a, Outstation<A, D>>> {
    feed(session, now, bytes, source)
}

/// The time on the test clock
fn read_clock(clock: &TestClock) -> MonotonicTime {
    *clock.lock().unwrap()
}

/// `time` as the core sees it: the outstation never reads the wall time
fn at(time: MonotonicTime) -> Now {
    Now::new(time, None)
}

/// The session a harness runs, which ends only when the harness drops
fn running<'s, 'a>(
    session: &'s mut Option<Session<'a, MockOutstationApplication, Database>>,
) -> &'s mut Session<'a, MockOutstationApplication, Database> {
    session
        .as_mut()
        .expect("the session ends only when the harness drops")
}

impl CoreHarness<'_> {
    // ---------- outstations ----------

    /// The only outstation of the channel
    fn only(&mut self) -> &mut TestStation {
        match self.stations {
            [only] => only,
            _ => panic!("the channel has several outstations: name one"),
        }
    }

    /// The outstation at `address`
    fn station(&mut self, address: u16) -> &mut TestStation {
        let address = EndpointAddress::raw(address);
        self.stations
            .iter_mut()
            .find(|x| x.address == address)
            .expect("the channel has an outstation at the address")
    }

    // ---------- steps ----------

    /// Feed the core `request` as one fragment from the master, then run it until it waits
    pub(crate) fn send_and_process(&mut self, request: &[u8]) {
        let destination = self.only().address;
        self.process(destination, request);
    }

    /// Feed the core `request` as one fragment from the master to the outstation at
    /// `destination`, then run it until it waits
    pub(crate) fn send_to(&mut self, destination: u16, request: &[u8]) {
        self.process(EndpointAddress::raw(destination), request);
    }

    pub(crate) fn test_request_response(&mut self, request: &[u8], response: &[u8]) {
        self.send_and_process(request);
        self.expect_response(response);
    }

    /// Send `request` and expect the outstation to send nothing
    pub(crate) fn test_request_no_response(&mut self, request: &[u8]) {
        self.send_and_process(request);
        self.expect_nothing_sent();
    }

    /// Feed the core `request` as one fragment from `source` to `destination`, in a single frame,
    /// then run it until it waits
    pub(crate) fn send_from(&mut self, source: u16, destination: u16, request: &[u8]) {
        let frames = request_frames(
            EndpointAddress::raw(source),
            EndpointAddress::raw(destination),
            &mut Sequence::default(),
            request,
        );
        self.send_raw(&frames);
    }

    /// Feed the core `bytes`, link frames from any source to any destination, as they are, writing
    /// each link-layer reply the core owes and handling each input they complete, then run it
    /// until it waits
    pub(crate) fn send_raw(&mut self, bytes: &[u8]) {
        assert_eq!(
            self.replies.front(),
            None,
            "examine the outstation's link-layer replies before sending it frames"
        );
        let replies = self.feed_bytes(bytes, "raw input");
        self.replies.extend(replies);
    }

    /// Run the I/O loop with `bytes` to read, from the master's physical address. Returns each
    /// link-layer reply the core wrote with where it went
    fn feed_bytes(&mut self, bytes: &[u8], step: &'static str) -> Vec<(Vec<u8>, PhysAddr)> {
        // otherwise a response sent before the request it should wait for would look like one sent
        // after it
        assert_eq!(
            self.sent.front(),
            None,
            "examine what the outstation sent before sending it frames"
        );
        self.io_loop(bytes, &mut Progress::new(step))
    }

    /// Feed the core `request` sent to the broadcast address of `mode`, then run it until it waits
    pub(crate) fn send_broadcast(&mut self, mode: BroadcastConfirmMode, request: &[u8]) {
        // a broadcast address goes on the wire like any other
        self.process(EndpointAddress::raw(mode.address()), request);
    }

    /// Feed the core `request` as one fragment from the master to `destination`, then run it
    /// until it waits
    fn process(&mut self, destination: EndpointAddress, request: &[u8]) {
        let frames = request_frames(self.source.link, destination, &mut self.seq, request);
        let replies = self.feed_bytes(&frames, "input");
        assert_eq!(replies, [], "unexpected link-layer reply");
    }

    /// Change the database without notifying the core, as its own accesses don't, then run the core
    /// until it waits, as an I/O loop woken by the change would
    pub(crate) fn transaction<R, F: FnOnce(&mut Database) -> R>(&mut self, func: F) -> R {
        let address = self.only().address.raw_value();
        self.transaction_on(address, func)
    }

    /// Change the database of the outstation at `address` as [`Self::transaction`] does
    pub(crate) fn transaction_on<R, F: FnOnce(&mut Database) -> R>(
        &mut self,
        address: u16,
        func: F,
    ) -> R {
        let result = running(&mut self.session)
            .manage()
            .database(EndpointAddress::raw(address))
            .expect("the channel has an outstation at the address")
            .with_database(func);
        self.run_until_idle(&mut Progress::new("transaction"));
        result
    }

    /// Move the test clock ahead by `duration`, polling the core at each deadline it returns on the
    /// way, as an I/O loop sleeping until each deadline would. The core isn't polled at the end
    /// unless a deadline falls there, since an I/O loop would still be asleep
    pub(crate) fn advance(&mut self, duration: Duration) {
        let mut progress = Progress::new("advance");
        let target = read_clock(self.clock).saturating_add(duration);
        while !self.step(target, &mut progress) {}
    }

    /// Move the test clock one step toward `target`: to the core's next deadline if it's due by
    /// then, polling the core there, and otherwise to `target`, without polling it. Returns whether
    /// the clock reached `target` without polling, so a deadline at `target` itself is polled and
    /// returns false. A callback the poll makes may move the clock past the deadline, as a slow
    /// application would
    fn step(&mut self, target: MonotonicTime, progress: &mut Progress) -> bool {
        match self.deadline.filter(|due| *due <= target) {
            Some(due) => {
                self.set_time(due);
                self.run_until_idle(progress);
                false
            }
            None => {
                self.set_time(target);
                true
            }
        }
    }

    /// Move the test clock to the core's next deadline and run the core there, as an I/O loop
    /// sleeping until it would
    pub(crate) fn advance_to_next_deadline(&mut self) {
        let due = self
            .deadline
            .expect("the outstation waits without a deadline");
        let now = read_clock(self.clock);
        self.advance(due.checked_duration_since(now).unwrap_or_default());
    }

    /// The deadline the core returned when it last waited
    pub(crate) fn deadline(&self) -> Option<MonotonicTime> {
        self.deadline
    }

    /// Poll the core until it waits, as an I/O loop woken by anything would
    pub(crate) fn poll_until_idle(&mut self) {
        self.run_until_idle(&mut Progress::new("poll"));
    }

    /// The time on the test clock, as the core sees it
    pub(crate) fn now(&self) -> Now {
        at(read_clock(self.clock))
    }

    /// Poll the core, recording each transmission and reporting each of its frames written at the
    /// time on the clock then, until the core waits for a deadline not yet due, or none
    fn run_until_idle(&mut self, progress: &mut Progress) {
        let replies = self.io_loop(&[], progress);
        assert_eq!(
            replies,
            [],
            "the outstation held frames it hadn't processed"
        );
    }

    /// The I/O loop: poll the core and do the one thing it returns, until the core waits, with
    /// every byte of `bytes` read, for a deadline not yet due, or none. A read takes as many of
    /// `bytes`, from the master's physical address, as the core lends space for. A link-layer
    /// reply is written and returned with where it went, and input is handled. A transmission is
    /// recorded with each of its frames reported written at the time on the clock then; one that
    /// starts before the first of `bytes` is read fails the step, since it would look like one
    /// sent after them
    fn io_loop(&mut self, mut bytes: &[u8], progress: &mut Progress) -> Vec<(Vec<u8>, PhysAddr)> {
        // whether the core may act on its own: once it has read some of the bytes, if any
        let mut free = bytes.is_empty();
        let mut replies = Vec::new();
        loop {
            let now = read_clock(self.clock);
            match running(&mut self.session).poll(at(now)) {
                Action::Wait { read, deadline, .. } => {
                    assert!(
                        self.frames.is_empty(),
                        "the outstation waited with a response partly sent"
                    );
                    if bytes.is_empty() {
                        progress.poll_at(now);
                        if Progress::waits(deadline, now) {
                            self.deadline = deadline;
                            return replies;
                        }
                    } else {
                        let count = fill(read, bytes, self.source.phys);
                        bytes = bytes.get(count..).unwrap_or_default();
                        free = true;
                    }
                }
                Action::Input { input, .. } => {
                    // counted, so input that stays ready after it's handled fails the step
                    progress.poll_at(now);
                    let mut future = pin!(input.handle(at(now)));
                    while poll_once(future.as_mut()).is_pending() {
                        progress.poll_at(read_clock(self.clock));
                    }
                }
                Action::Transmit { tx, .. } if is_reply(tx.chunk().bytes()) => {
                    let chunk = tx.chunk();
                    replies.push((chunk.bytes().to_vec(), chunk.destination()));
                    assert!(tx.written(at(now)).is_none(), "a reply ends its write");
                }
                Action::Transmit { tx, .. } => {
                    assert!(
                        free,
                        "the outstation had something to send before the frames arrived"
                    );
                    // the next frame of a response is progress, bounded by the response's size
                    // instead
                    if self.frames.is_empty() {
                        progress.poll_at(now);
                    }
                    let chunk = tx.chunk();
                    let frame = chunk.bytes().to_vec();
                    let route = Route {
                        source: EndpointAddress::raw(u16::from_le_bytes([frame[6], frame[7]])),
                        phys: chunk.destination(),
                    };
                    let ended = commit(tx, at(read_clock(self.clock))).is_none();
                    self.collect(route, frame, ended);
                }
                Action::Close { fault, .. } => {
                    panic!("the outstation closed the session: {fault}")
                }
            }
        }
    }

    /// Collect `frame`, from and to `route`, which `ended` its transmission or not, recording the
    /// transmission once it has ended
    fn collect(&mut self, route: Route, frame: Vec<u8>, ended: bool) {
        assert!(
            self.stations.iter().any(|x| x.address == route.source),
            "a frame came from an address the channel doesn't have: {}",
            route.source
        );
        if let Some((first, _)) = self.pending.first() {
            assert_eq!(
                *first, route,
                "the frames of a transmission came from or went to different places"
            );
        }
        let collected = self.frames.collect(&frame, ended);
        self.pending.push((route, frame));
        let Some((destination, sent)) = collected else {
            return;
        };
        let frames: Vec<u8> = core::mem::take(&mut self.pending)
            .into_iter()
            .flat_map(|(_, frame)| frame)
            .collect();
        if let Sent::Fragment(fragment) = &sent {
            let expected = fragment_frames(
                LinkRole::Outstation,
                route.source,
                destination,
                &mut self.tx_seq,
                fragment,
            );
            assert_eq!(
                frames, expected,
                "the frames of a response, numbered on from the last response"
            );
        }
        self.sent.push_back(Transmitted {
            source: route.source,
            destination,
            phys: route.phys,
            sent,
            frames,
            at: read_clock(self.clock).to_elapsed(),
        });
    }

    /// Move the test clock to `time` unless it is already past it
    pub(crate) fn set_time(&self, time: MonotonicTime) {
        let mut clock = self.clock.lock().unwrap();
        *clock = time.max(*clock);
    }

    /// How far the test clock has moved since the outstation was built
    pub(crate) fn elapsed(&self) -> Duration {
        read_clock(self.clock).to_elapsed()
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

    /// Run the core for `duration` and check that it sends nothing, not even a link status request,
    /// and that no callback is left that the test hasn't examined, whether made before or during it
    pub(crate) fn expect_silence_for(&mut self, duration: Duration) {
        self.advance(duration);
        self.expect_nothing_sent();
        for station in self.stations.iter_mut() {
            station.events.check_no_events();
        }
    }

    /// With unsolicited responses enabled after the null response, add binary input 0's class 1
    /// event and expect the unsolicited response with sequence 1 that carries it, which waits for
    /// its confirm; returns that response
    pub(crate) fn send_unsolicited_event(&mut self) -> Vec<u8> {
        self.transaction(add_binary_event);
        self.expect_unsolicited(1, iin1::RESTART, &g2v1_events(0..1))
    }

    /// Expect the unsolicited response with `seq`, `iin1` and `objects`, which waits for its
    /// confirm; returns that response
    pub(crate) fn expect_unsolicited(&mut self, seq: u8, iin1: u8, objects: &[u8]) -> Vec<u8> {
        let response = unsolicited(seq, iin1, objects);
        self.expect_response(&response);
        self.check_events(&[Event::EnterUnsolicitedConfirmWait(seq)]);
        response
    }

    /// Expect the null unsolicited response of each outstation at the `stations` addresses, in
    /// that order, then confirm each and enable its unsolicited responses for classes 1, 2 and 3
    pub(crate) fn start_unsolicited_of(&mut self, stations: &[u16]) {
        for station in stations {
            self.expect_response_from(*station, &null_unsolicited(0));
            self.check_events_of(*station, &[Event::EnterUnsolicitedConfirmWait(0)]);
        }
        for station in stations {
            self.send_to(*station, &unsolicited_confirm(0));
            self.check_events_of(*station, &[Event::UnsolicitedConfirmReceived(0)]);
            self.send_to(*station, ENABLE_UNSOLICITED_SEQ_0);
            self.expect_response_from(*station, &empty_response(0, 0));
        }
    }

    /// Confirm the solicited response with `seq`, expecting the confirm to clear the events with
    /// the `cleared` ids, in order, and leave `remaining`
    pub(crate) fn confirm_solicited(&mut self, seq: u8, cleared: Range<u64>, remaining: Remaining) {
        self.send_and_process(&confirm(seq));
        self.check_cleared(Event::SolicitedConfirmReceived(seq), cleared, remaining);
    }

    /// Confirm the unsolicited response with `seq`, which carried events, expecting the confirm to
    /// clear the events with the `cleared` ids, in order, and leave `remaining`
    pub(crate) fn confirm_unsolicited(
        &mut self,
        seq: u8,
        cleared: Range<u64>,
        remaining: Remaining,
    ) {
        self.send_and_process(&unsolicited_confirm(seq));
        self.check_cleared(Event::UnsolicitedConfirmReceived(seq), cleared, remaining);
    }

    fn check_cleared(&mut self, received: Event, cleared: Range<u64>, remaining: Remaining) {
        self.check_events(&[received, Event::BeginConfirm]);
        for id in cleared {
            self.check_events(&[Event::Cleared(id)]);
        }
        self.check_events(&[Event::EndConfirm(remaining)]);
    }

    // ---------- what the outstation sent ----------

    /// The next thing the outstation sent that the test hasn't looked at, if any
    pub(crate) fn pop_transmitted(&mut self) -> Option<Transmitted> {
        self.sent.pop_front()
    }

    /// The next response the only outstation sent that the test hasn't looked at, if any, which
    /// went to the master
    fn pop_response(&mut self) -> Option<Vec<u8>> {
        let (destination, bytes) = self.pop_response_to()?;
        assert_eq!(destination, self.source.link, "a response went elsewhere");
        Some(bytes)
    }

    /// The next response the only outstation sent that the test hasn't looked at, if any, and
    /// where it went
    fn pop_response_to(&mut self) -> Option<(EndpointAddress, Vec<u8>)> {
        let address = self.only().address;
        let transmitted = self.sent.pop_front()?;
        assert_eq!(
            transmitted.source, address,
            "a response came from elsewhere"
        );
        assert_eq!(
            transmitted.phys, self.source.phys,
            "a response went elsewhere"
        );
        Some((transmitted.destination, transmitted.response()))
    }

    pub(crate) fn expect_response(&mut self, response: &[u8]) {
        assert_eq!(self.pop_response().as_deref(), Some(response));
    }

    /// Expect the next response the outstation sent to be `response`, sent to `destination`
    pub(crate) fn expect_response_to(&mut self, destination: u16, response: &[u8]) {
        assert_eq!(
            self.pop_response_to(),
            Some((EndpointAddress::raw(destination), response.to_vec()))
        );
    }

    /// Expect the next thing the channel sent to be `response`, from the outstation at `source` to
    /// the master
    pub(crate) fn expect_response_from(&mut self, source: u16, response: &[u8]) {
        let transmitted = self.sent.pop_front().expect("a response");
        assert_eq!(
            (
                transmitted.source,
                transmitted.destination,
                transmitted.phys
            ),
            (
                EndpointAddress::raw(source),
                self.source.link,
                self.source.phys
            )
        );
        assert_eq!(transmitted.response(), response);
    }

    /// Expect the next link-layer reply the outstation wrote to raw frames to be `reply`, written
    /// to where the frames came from
    pub(crate) fn expect_reply(&mut self, reply: &[u8]) {
        assert_eq!(
            self.replies.pop_front(),
            Some((reply.to_vec(), self.source.phys))
        );
    }

    /// The outstation wrote no link-layer reply the test hasn't looked at
    pub(crate) fn expect_no_reply(&mut self) {
        assert_eq!(self.replies.front(), None);
    }

    /// The next response the outstation sent that the test hasn't looked at, which must be there
    pub(crate) fn next_response(&mut self) -> Vec<u8> {
        self.pop_response().expect("a response")
    }

    pub(crate) fn expect_link_status_request(&mut self) {
        self.pop_link_status_request();
    }

    /// Expect the next thing the outstation sent to be a link status request to the master that
    /// is exactly `frame`
    pub(crate) fn expect_link_status_request_frame(&mut self, frame: &[u8]) {
        assert_eq!(self.pop_link_status_request(), frame);
    }

    /// The frame of the next thing the outstation sent, which must be a link status request to
    /// the master
    fn pop_link_status_request(&mut self) -> Vec<u8> {
        match self.sent.pop_front() {
            Some(Transmitted {
                destination,
                sent: Sent::LinkStatusRequest,
                frames,
                ..
            }) if destination == self.source.link => frames,
            x => panic!(
                "expected a link status request to the master, but the outstation sent {x:?}"
            ),
        }
    }

    /// Whether the outstation sent something the test hasn't looked at
    pub(crate) fn has_sent(&self) -> bool {
        !self.sent.is_empty()
    }

    /// The outstation sent nothing the test hasn't looked at, neither a response nor a link status
    /// request
    pub(crate) fn expect_nothing_sent(&mut self) {
        assert_eq!(self.sent.front(), None);
    }

    /// Every response the outstation sent that the test hasn't looked at
    pub(crate) fn drain_responses(&mut self) -> Vec<Vec<u8>> {
        core::iter::from_fn(|| self.pop_response()).collect()
    }

    /// Every response the outstation sent that the test hasn't looked at, each with how far the
    /// test clock had moved when it was sent
    pub(crate) fn drain_timed_responses(&mut self) -> Vec<(Duration, Vec<u8>)> {
        core::iter::from_fn(|| {
            let at = self.sent.front()?.at;
            Some((at, self.pop_response()?))
        })
        .collect()
    }

    // ---------- callbacks ----------

    pub(crate) fn next_event(&mut self) -> Event {
        self.only().events.next_event()
    }

    pub(crate) fn check_events(&mut self, expected: &[Event]) {
        self.only().events.check_events(expected);
    }

    /// Check the next callbacks of the outstation at `address`
    pub(crate) fn check_events_of(&mut self, address: u16, expected: &[Event]) {
        self.station(address).events.check_events(expected);
    }

    pub(crate) fn check_no_events(&mut self) {
        self.only().events.check_no_events();
    }

    /// Every callback already made that the test hasn't looked at
    pub(crate) fn drain_events(&mut self) -> Vec<Event> {
        self.only().events.drain_events()
    }

    /// Every callback the outstation at `address` already made that the test hasn't looked at
    pub(crate) fn drain_events_of(&mut self, address: u16) -> Vec<Event> {
        self.station(address).events.drain_events()
    }

    // ---------- settings ----------

    /// The settings of the application of the outstation at `address`
    pub(crate) fn application_data_of(&mut self, address: u16) -> Arc<Mutex<ApplicationData>> {
        self.station(address).application_data.clone()
    }

    /// Make the control handler return `status` for every control at `index`
    pub(crate) fn set_control_status(&mut self, index: u16, status: CommandStatus) {
        self.only()
            .control_statuses
            .lock()
            .unwrap()
            .insert(index, status);
    }

    /// Report each `on_request_from_idle` call from now on as [`Event::RequestFromIdle`]
    pub(crate) fn record_requests_from_idle(&mut self) {
        self.only()
            .requests_from_idle
            .store(true, Ordering::Relaxed);
    }
}

impl<'a> CoreHarness<'a> {
    /// The session, for a test that polls it directly, as when it writes a frame at a time of its
    /// own or drops an input's future. What that test's polls send and handle isn't recorded
    pub(crate) fn session(&mut self) -> &mut Session<'a, MockOutstationApplication, Database> {
        running(&mut self.session)
    }
}

/// Dropping the harness ends its session, as a lost connection does, when the session drops after
/// these checks: ending it makes no callback and sends nothing. A test examines everything the
/// outstation sent and every callback it made, unless it already failed
impl Drop for CoreHarness<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        // end the session first, so the checks see any callback its end made
        drop(self.session.take());
        assert_eq!(
            self.sent.front(),
            None,
            "the test ended without examining everything the outstation sent"
        );
        assert_eq!(
            self.replies.front(),
            None,
            "the test ended without examining every link-layer reply"
        );
        for station in self.stations.iter_mut() {
            assert_eq!(
                station.events.poll(),
                None,
                "the test ended without examining every callback of {}",
                station.address
            );
        }
    }
}
