// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! A master and an outstation of `dnp3-core` run against each other in memory, on one thread,
//! with a clock that moves only when a test runs them for a while

use std::cell::Cell;
use std::future::Future;
use std::io::Write as _;
use std::pin::pin;
use std::rc::Rc;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use dnp3_alloc_tests::{allocations_in, Counts};
use dnp3_core::app::measurement::{AnalogInput, Flags, Time};
use dnp3_core::app::{EventClasses, FunctionCode, Period, Sequence, Timestamp};
use dnp3_core::driver::{Action, Core, Input, MonotonicTime, Now, PhysAddr, Read, Transmit};
use dnp3_core::link::{EndpointAddress, LinkErrorMode};
use dnp3_core::master::{
    self, AssociationConfig, Complete, Completions, HeaderInfo, Master, MasterApplication,
    MasterConfig, MasterSetup, NoReader, ReadHandler, ReadRequest, TaskError, TaskType,
};
use dnp3_core::outstation::database::{
    Add, AnalogInputConfig, Database, DatabaseConfig, EventBufferConfig, EventClass, Update,
    UpdateOptions,
};
use dnp3_core::outstation::{
    self, ApplicationIin, ChannelConfig, Outstation, OutstationApplication, OutstationConfig,
    OutstationSetup, OutstationTransport, RequestError,
};

/// How long a cycle lasts: the period of a poll, or of a keep-alive
pub(crate) const CYCLE: Duration = Duration::from_secs(10);

/// The cycles each test measures: enough for a sequence number of the transport layer (64 values)
/// to wrap, and for an allocation made once every few dozen cycles to show
pub(crate) const CYCLES: usize = 64;

/// The cycles each test runs before it measures, so whatever is allocated the first time is
/// allocated by then
const WARM_UP_CYCLES: usize = 2;

/// How long the master and outstation run after the session begins before the first cycle: long
/// enough for the startup sequence, and anything it leaves to retry, to finish
const STARTUP: Duration = Duration::from_secs(60);

/// The analog inputs of the outstation, from index 0, whose classes go 1, 2, 3, 1, ...
pub(crate) const ANALOG_INPUTS: u16 = 128;

/// The analog inputs a test that makes events changes each cycle: one of each class
pub(crate) const CHANGED_PER_CYCLE: u16 = 3;

/// How often the master and the outstation together may be polled at one instant before the run
/// fails: a core that never waits uses it up quickly, where a cycle polls each a few times per
/// frame it sends
const POLLS_PER_INSTANT: usize = 128;

/// How long a test may run in wall-clock time before the process is aborted, since a core that
/// never returns can't be failed any other way
const WALL_CLOCK_BOUND: Duration = Duration::from_secs(30);

/// How many bytes one direction of the in-memory link holds: far more than a cycle sends
const WIRE_CAPACITY: usize = 8192;

const MASTER_ADDRESS: u16 = 1;
const OUTSTATION_ADDRESS: u16 = 1024;

/// The wall time the master's clock starts at, in milliseconds since the Unix epoch
const WALL_START: u64 = 1_700_000_000_000;

fn outstation_address() -> EndpointAddress {
    EndpointAddress::try_new(OUTSTATION_ADDRESS).unwrap()
}

/// What the master and the outstation are built with. [`Setup::new`] has nothing periodic but the
/// startup sequence: no poll, no unsolicited responses, no keep-alives
pub(crate) struct Setup {
    pub(crate) association: AssociationConfig,
    /// a poll whose period is a [`CYCLE`]
    pub(crate) poll: Option<ReadRequest>,
    pub(crate) outstation: OutstationConfig,
    pub(crate) channel: ChannelConfig,
}

impl Setup {
    pub(crate) fn new() -> Self {
        Self {
            association: AssociationConfig::default()
                .disable_unsol_classes(EventClasses::none())
                .enable_unsol_classes(EventClasses::none())
                .keep_alive(None),
            poll: None,
            outstation: OutstationConfig::new(outstation_address()),
            channel: ChannelConfig::default().keep_alive(None),
        }
    }
}

/// What happened over the cycles a test measured, as the applications and the in-memory link saw
/// it
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Tally {
    /// startup integrity polls that succeeded
    pub(crate) startup_integrity: usize,
    /// runs of the poll that succeeded
    pub(crate) polls: usize,
    /// time synchronizations that succeeded
    pub(crate) time_syncs: usize,
    /// tasks that started with RECORD_CURRENT_TIME, as a LAN time synchronization does
    pub(crate) record_current_time_starts: usize,
    /// tasks that started with DELAY_MEASURE, as a non-LAN time synchronization does
    pub(crate) delay_measure_starts: usize,
    /// other tasks that succeeded
    pub(crate) other_tasks: usize,
    /// tasks that failed
    pub(crate) failed_tasks: usize,
    /// analog input values the master received, static or events
    pub(crate) analog_values: usize,
    /// unsolicited responses the master processed, duplicates included
    pub(crate) unsolicited: usize,
    /// absolute times the master wrote to the outstation
    pub(crate) time_writes: usize,
    /// events the outstation cleared when they were confirmed
    pub(crate) events_cleared: usize,
    /// unsolicited responses the outstation saw confirmed
    pub(crate) unsolicited_confirms: usize,
    /// confirms the outstation waited for in vain, solicited or unsolicited
    pub(crate) confirm_timeouts: usize,
    /// link frames the master sent
    pub(crate) master_frames: Frames,
    /// link frames the outstation sent
    pub(crate) outstation_frames: Frames,
}

/// Link frames one side sent, by link function
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Frames {
    /// user data: a fragment, or a segment of one
    pub(crate) data: usize,
    /// REQUEST_LINK_STATUS
    pub(crate) link_status_requests: usize,
    /// LINK_STATUS
    pub(crate) link_status_replies: usize,
    /// anything else
    pub(crate) other: usize,
}

impl Frames {
    /// `count` user data frames, and nothing else
    pub(crate) fn data(count: usize) -> Self {
        Self {
            data: count,
            ..Self::default()
        }
    }

    /// Count `frame` by its link function
    fn count(&mut self, frame: &[u8]) {
        // the control field: PRM (0x40) marks a primary frame, and the low nibble is the function
        let control = frame[3];
        let primary = control & 0x40 != 0;
        match (primary, control & 0x0F) {
            // CONFIRMED_USER_DATA and UNCONFIRMED_USER_DATA
            (true, 0x03 | 0x04) => self.data += 1,
            (true, 0x09) => self.link_status_requests += 1,
            (false, 0x0B) => self.link_status_replies += 1,
            _ => self.other += 1,
        }
    }
}

/// What the applications and the fixture record, and what the outstation's application reports
struct Recorder {
    tally: Cell<Tally>,
    /// whether the outstation asks for the time (IIN1.4 NEED_TIME)
    need_time: Cell<bool>,
}

impl Recorder {
    fn record<F: FnOnce(&mut Tally)>(&self, f: F) {
        let mut tally = self.tally.get();
        f(&mut tally);
        self.tally.set(tally);
    }
}

/// The master's application, which counts the values it receives and how its tasks end
pub(crate) struct MasterApp(Rc<Recorder>);

impl ReadHandler for MasterApp {
    fn handle_analog_input(
        &mut self,
        _info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (AnalogInput, u16)>,
    ) {
        let count = iter.count();
        self.0.record(|tally| tally.analog_values += count);
    }
}

impl MasterApplication for MasterApp {
    type RequestReader = NoReader;
    type FileReader = NoReader;

    fn on_task_start(&mut self, _task_type: TaskType, function: FunctionCode, _seq: Sequence) {
        self.0.record(|tally| match function {
            FunctionCode::RecordCurrentTime => tally.record_current_time_starts += 1,
            FunctionCode::DelayMeasure => tally.delay_measure_starts += 1,
            _ => {}
        });
    }

    fn on_task_success(&mut self, task_type: TaskType, _function: FunctionCode, _seq: Sequence) {
        self.0.record(|tally| match task_type {
            TaskType::StartupIntegrity => tally.startup_integrity += 1,
            TaskType::PeriodicPoll => tally.polls += 1,
            TaskType::TimeSync => tally.time_syncs += 1,
            _ => tally.other_tasks += 1,
        });
    }

    fn on_task_fail(&mut self, _task_type: TaskType, _error: TaskError) {
        self.0.record(|tally| tally.failed_tasks += 1);
    }

    fn on_unsolicited_response(&mut self, _is_duplicate: bool, _seq: Sequence) {
        self.0.record(|tally| tally.unsolicited += 1);
    }
}

/// The tests make no requests, so the sink of each drops what it's completed with
pub(crate) struct NoRequests;

impl Completions for NoRequests {
    type Sink<T: 'static> = Self;
    type ReadSink<R> = Self;
}

impl<T> Complete<T> for NoRequests {
    fn complete(self, _value: T) {}
}

/// The outstation's application, which asks for the time while the test wants it to, and counts
/// the times written and the events cleared
pub(crate) struct OutstationApp(Rc<Recorder>);

impl OutstationApplication for OutstationApp {
    fn application_iin(&self) -> ApplicationIin {
        ApplicationIin {
            need_time: self.0.need_time.get(),
            ..ApplicationIin::default()
        }
    }

    async fn write_absolute_time(&mut self, _time: Timestamp) -> Result<(), RequestError> {
        self.0.need_time.set(false);
        self.0.record(|tally| tally.time_writes += 1);
        Ok(())
    }

    fn event_cleared(&mut self, _id: u64) {
        self.0.record(|tally| tally.events_cleared += 1);
    }

    fn on_unsolicited_confirmed(&mut self, _ecsn: Sequence) {
        self.0.record(|tally| tally.unsolicited_confirms += 1);
    }

    fn on_solicited_confirm_timeout(&mut self, _ecsn: Sequence) {
        self.0.record(|tally| tally.confirm_timeouts += 1);
    }

    fn on_unsolicited_confirm_timeout(&mut self, _ecsn: Sequence, _retry: bool) {
        self.0.record(|tally| tally.confirm_timeouts += 1);
    }
}

type MasterCore = Master<MasterApp, NoRequests>;
type OutstationCore = Outstation<OutstationApp, Database>;

/// A master and an outstation, built and between sessions
pub(crate) struct Cores {
    master: MasterCore,
    outstation: OutstationCore,
    recorder: Rc<Recorder>,
}

impl Cores {
    pub(crate) fn new(setup: Setup) -> Self {
        let start = MonotonicTime::from_elapsed(Duration::ZERO);
        let recorder = Rc::new(Recorder {
            tally: Cell::new(Tally::default()),
            need_time: Cell::new(false),
        });

        let mut associations = MasterSetup::new();
        let mut association = associations
            .add_association(
                outstation_address(),
                PhysAddr::NONE,
                setup.association,
                MasterApp(recorder.clone()),
                start,
            )
            .unwrap();
        if let Some(poll) = setup.poll {
            association.add_poll(poll, Period::saturating(CYCLE), start);
        }
        let master = Master::stream(
            &MasterConfig::new(EndpointAddress::try_new(MASTER_ADDRESS).unwrap()),
            associations,
            LinkErrorMode::Close,
        );

        let mut database = Database::new(DatabaseConfig::new(EventBufferConfig::all_classes(100)));
        let classes = [EventClass::Class1, EventClass::Class2, EventClass::Class3];
        for (index, class) in (0..ANALOG_INPUTS).zip(classes.into_iter().cycle()) {
            assert!(database.add(index, Some(class), AnalogInputConfig::default()));
        }
        let outstation = Outstation::new(
            &setup.channel,
            OutstationSetup::single(setup.outstation, database, OutstationApp(recorder.clone())),
            OutstationTransport::stream(LinkErrorMode::Close),
            start,
        );

        Self {
            master,
            outstation,
            recorder,
        }
    }

    /// Begin a session of each, connected to each other, and run them through the startup
    /// sequence
    pub(crate) fn begin(&mut self) -> Pair<'_> {
        let mut pair = Pair {
            master: self.master.begin_session(None),
            outstation: self.outstation.begin_session(None),
            recorder: &self.recorder,
            to_master: Wire::new(),
            to_outstation: Wire::new(),
            master_frames: Frames::default(),
            outstation_frames: Frames::default(),
            now: Duration::ZERO,
            polls_at_now: 0,
            changes: 0,
            _bound: WallClockBound::new(),
        };
        pair.run_for(STARTUP);
        let tally = pair.recorder.tally.get();
        // a startup that completed read the outstation's data, which it does again once it has
        // cleared the outstation's restart indication, and failed nothing
        assert_eq!((tally.startup_integrity > 0, tally.failed_tasks), (true, 0));
        pair
    }
}

/// A session of the master and one of the outstation, connected in memory
pub(crate) struct Pair<'a> {
    master: master::Session<'a, MasterApp, NoRequests>,
    outstation: outstation::Session<'a, OutstationApp, Database>,
    recorder: &'a Recorder,
    to_master: Wire,
    to_outstation: Wire,
    /// the link frames the master sent
    master_frames: Frames,
    /// the link frames the outstation sent
    outstation_frames: Frames,
    /// the monotonic time
    now: Duration,
    /// how often the cores were polled at `now`
    polls_at_now: usize,
    /// how often the analog inputs changed, which is also their latest value
    changes: u32,
    _bound: WallClockBound,
}

/// Where one side of a [`Pair`] got to in a step
enum Step {
    /// it did something, or has something due now
    Busy,
    /// it waits for bytes, or for the deadline, which is later than now
    Idle(Option<MonotonicTime>),
}

impl Pair<'_> {
    /// Run [`WARM_UP_CYCLES`] cycles, then [`CYCLES`] more, each of which calls `cycle` and then
    /// runs both sides for a [`CYCLE`]. Returns what happened over the later cycles, and what
    /// they asked of the allocator
    pub(crate) fn measure<F: FnMut(&mut Self)>(&mut self, mut cycle: F) -> (Tally, Counts) {
        for _ in 0..WARM_UP_CYCLES {
            cycle(self);
            self.run_for(CYCLE);
        }
        self.recorder.tally.set(Tally::default());
        self.master_frames = Frames::default();
        self.outstation_frames = Frames::default();
        let counts = allocations_in(|| {
            for _ in 0..CYCLES {
                cycle(self);
                self.run_for(CYCLE);
            }
        });
        let tally = Tally {
            master_frames: self.master_frames,
            outstation_frames: self.outstation_frames,
            ..self.recorder.tally.get()
        };
        (tally, counts)
    }

    /// Change the first [`CHANGED_PER_CYCLE`] analog inputs, one of each class, which makes an
    /// event of each
    pub(crate) fn change_analog_inputs(&mut self) {
        self.changes += 1;
        let value = AnalogInput::new(
            f64::from(self.changes),
            Flags::ONLINE,
            Time::synchronized(0),
        );
        let mut manage = self.outstation.manage();
        let database = manage.database(outstation_address()).unwrap();
        for index in 0..CHANGED_PER_CYCLE {
            database.update(index, &value, UpdateOptions::detect_event());
        }
    }

    /// Have the outstation ask for the time, until the master writes it
    pub(crate) fn need_time(&mut self) {
        self.recorder.need_time.set(true);
    }

    /// Run both sides until `duration` has passed, moving the clock to each deadline in turn
    fn run_for(&mut self, duration: Duration) {
        let end = self.now + duration;
        loop {
            let next = self
                .settle()
                .map(MonotonicTime::to_elapsed)
                .filter(|next| *next <= end)
                .unwrap_or(end);
            if next == self.now {
                return;
            }
            self.now = next;
            self.polls_at_now = 0;
        }
    }

    /// Run both sides until each waits for something later than now. Returns the earlier of their
    /// deadlines
    fn settle(&mut self) -> Option<MonotonicTime> {
        loop {
            let master = self.step_master();
            let outstation = self.step_outstation();
            if let (Step::Idle(master), Step::Idle(outstation)) = (master, outstation) {
                return match (master, outstation) {
                    (Some(master), Some(outstation)) => Some(master.min(outstation)),
                    (master, outstation) => master.or(outstation),
                };
            }
        }
    }

    /// Poll the master, and do what it asks
    fn step_master(&mut self) -> Step {
        self.count_poll();
        let monotonic = MonotonicTime::from_elapsed(self.now);
        let millis = u64::try_from(self.now.as_millis()).unwrap();
        let now = Now::new(monotonic, Some(Timestamp::new(WALL_START + millis)));
        act(
            self.master.poll(now),
            now,
            monotonic,
            &mut self.to_master,
            &mut self.to_outstation,
            &mut self.master_frames,
            |input| block_on(input.handle(now)),
        )
    }

    /// Poll the outstation, and do what it asks
    fn step_outstation(&mut self) -> Step {
        self.count_poll();
        let monotonic = MonotonicTime::from_elapsed(self.now);
        let now = Now::new(monotonic, None);
        act(
            self.outstation.poll(now),
            now,
            monotonic,
            &mut self.to_outstation,
            &mut self.to_master,
            &mut self.outstation_frames,
            |input| block_on(input.handle(now)),
        )
    }

    /// Count a poll of either side at the current instant, failing the run if they've been polled
    /// too often
    fn count_poll(&mut self) {
        self.polls_at_now += 1;
        assert!(
            self.polls_at_now <= POLLS_PER_INSTANT,
            "polled {POLLS_PER_INSTANT} times at {:?} without both sides waiting",
            self.now
        );
    }
}

/// Do what one side's `action` at `now` asks: read what `incoming` holds, write what it sends to
/// `outgoing` and count the frames in `sent`, and handle its input with `handle`
fn act<'a, C: Core, H: FnOnce(Input<'a, C>)>(
    action: Action<'a, C>,
    now: Now,
    monotonic: MonotonicTime,
    incoming: &mut Wire,
    outgoing: &mut Wire,
    sent: &mut Frames,
    handle: H,
) -> Step {
    match action {
        Action::Transmit { tx, .. } => {
            transmit(tx, now, outgoing, sent);
            Step::Busy
        }
        Action::Input { input, .. } => {
            handle(input);
            Step::Busy
        }
        Action::Wait { read, deadline, .. } => incoming.wait(read, deadline, monotonic),
        Action::Close { fault, .. } => panic!("a session closed: {fault:?}"),
    }
}

/// Write the frames of the transmission `tx` begins into `wire`, counting them in `sent`
fn transmit<C: Core>(mut tx: Transmit<'_, C>, now: Now, wire: &mut Wire, sent: &mut Frames) {
    loop {
        let bytes = tx.chunk().bytes();
        sent.count(bytes);
        wire.push(bytes);
        match tx.written(now) {
            Some(next) => tx = next,
            None => return,
        }
    }
}

/// One direction of the in-memory link: the bytes one side wrote that the other hasn't read yet,
/// in a buffer allocated up front
struct Wire {
    bytes: Box<[u8]>,
    len: usize,
}

impl Wire {
    fn new() -> Self {
        Self {
            bytes: vec![0; WIRE_CAPACITY].into_boxed_slice(),
            len: 0,
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        let end = self.len + bytes.len();
        self.bytes[self.len..end].copy_from_slice(bytes);
        self.len = end;
    }

    /// What a side that waits does: read the bytes written to it, if there are any, or else wait
    /// for `deadline` if it's later than `now`
    fn wait<C: Core>(
        &mut self,
        mut read: Read<'_, C>,
        deadline: Option<MonotonicTime>,
        now: MonotonicTime,
    ) -> Step {
        if self.len > 0 {
            let space = read.space();
            let count = space.len().min(self.len);
            space[..count].copy_from_slice(&self.bytes[..count]);
            self.bytes.copy_within(count..self.len, 0);
            self.len -= count;
            read.received(count, PhysAddr::NONE);
            return Step::Busy;
        }
        match deadline {
            Some(deadline) if deadline <= now => Step::Busy,
            deadline => Step::Idle(deadline),
        }
    }
}

/// Run `future`, whose callbacks never wait, to completion
fn block_on<F: Future>(future: F) -> F::Output {
    let mut context = Context::from_waker(Waker::noop());
    match pin!(future).poll(&mut context) {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("a callback waited, which none of the fixture's does"),
    }
}

/// Aborts the process if the test that made it runs for longer than [`WALL_CLOCK_BOUND`]
struct WallClockBound {
    _finished: Sender<()>,
}

impl WallClockBound {
    fn new() -> Self {
        let name = std::thread::current()
            .name()
            .unwrap_or("<unnamed>")
            .to_owned();
        let (finished, wait) = mpsc::channel::<()>();
        std::thread::spawn(move || {
            // dropping the bound disconnects the channel
            if let Err(RecvTimeoutError::Timeout) = wait.recv_timeout(WALL_CLOCK_BOUND) {
                // the test harness captures eprintln!, and the capture is lost when aborting
                let _ = writeln!(
                    std::io::stderr(),
                    "test {name} didn't finish within {WALL_CLOCK_BOUND:?}; aborting"
                );
                std::process::abort();
            }
        });
        Self {
            _finished: finished,
        }
    }
}
