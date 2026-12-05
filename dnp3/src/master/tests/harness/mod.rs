// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::app::measurement::{
    AnalogInput, AnalogInputDeadBand, BinaryInput, DoubleBitBinaryInput,
};
use crate::app::{BufferSize, FunctionCode, ResponseHeader, Sequence, Timeout, Timestamp};
use crate::decode::AppDecodeLevel;
use crate::link::header::{FrameInfo, FrameType};
use crate::link::{EndpointAddress, LinkConfig, LinkErrorMode};
use crate::master::association::AssociationConfig;
use crate::master::session::core::MasterCore;
use crate::master::session::task::MasterTask;
use crate::master::test_fixtures::SYSTEM_TIME;
use crate::master::tests::file::RecordingReader;
use crate::master::{
    AssociationHandle, FileAction, FileError, FileReader, HeaderInfo, MasterApplication,
    MasterChannel, MasterChannelConfig, MasterConfig, ReadHandler, ReadType, TaskError, TaskType,
};
use crate::phys::{PhysAddr, PhysLayer};
use crate::transport::mock::reader::RxFrameInfo;
use crate::transport::mock::MockTransport;
use crate::util::clock::TokioClock;
use crate::util::lifecycle::{Enabled, RunError, StopReason};

pub(crate) mod link;
pub(crate) mod requests;

pub(crate) async fn create_association(config: AssociationConfig) -> TestHarness {
    create_association_with_app(config, TestApp::new()).await
}

/// Like [`create_association`], with the association's application telling the time as `time`
/// says
pub(crate) async fn create_association_with_time(
    config: AssociationConfig,
    time: TestTime,
) -> TestHarness {
    create_association_with_app(config, TestApp::new().time(time)).await
}

/// Like [`create_association`], with `app` as the association's application
pub(crate) async fn create_association_with_app(
    config: AssociationConfig,
    app: TestApp,
) -> TestHarness {
    create(config, app, false, false).await
}

/// Like [`create_association`], with the master parsing zero-length strings as `parse` says
pub(crate) async fn create_association_parsing_zero_length_strings(
    config: AssociationConfig,
    parse: bool,
) -> TestHarness {
    create(config, TestApp::new(), false, parse).await
}

/// Like [`create_association`], but [`TestHarness::run_again`] can run the master again after a run
/// ends
pub(crate) async fn create_rerunnable_association(config: AssociationConfig) -> TestHarness {
    create(config, TestApp::new(), true, false).await
}

/// Run the master on a new mock I/O, first waiting while it's disabled as the channel does. When
/// the run ends, the master goes to `keep`, if any
fn spawn_run(
    mut task: MasterTask<TestApp, MockTransport>,
    keep: Option<oneshot::Sender<MasterTask<TestApp, MockTransport>>>,
) -> (JoinHandle<RunError>, sfio_tokio_mock_io::Handle) {
    let (io, io_handle) = sfio_tokio_mock_io::mock();
    let mut io = PhysLayer::mock(io);
    let run = tokio::spawn(async move {
        let err = run_until_stopped(&mut task, &mut io).await;
        if err == RunError::Stop(StopReason::Shutdown) {
            // terminal, as for the real tasks
            task.finish().await;
        } else if let Some(keep) = keep {
            // a harness that was dropped won't run it again
            drop(keep.send(task));
        }
        err
    });
    (run, io_handle)
}

/// Wait while disabled, then run the master on `io`
async fn run_until_stopped(
    task: &mut MasterTask<TestApp, MockTransport>,
    io: &mut PhysLayer,
) -> RunError {
    while task.enabled() == Enabled::No {
        if let Err(reason) = task.process_next_message().await {
            return RunError::Stop(reason);
        }
    }
    task.run(io).await
}

async fn create(
    mut config: AssociationConfig,
    app: TestApp,
    rerunnable: bool,
    parse_zero_length_strings: bool,
) -> TestHarness {
    // use a 1-second timeout for all tests
    config.response_timeout = Timeout::from_secs(1).unwrap();

    let outstation_address = EndpointAddress::try_new(1024).unwrap();

    let task_config = MasterChannelConfig::new(
        MasterConfig::new(EndpointAddress::try_new(1).unwrap())
            .tx_buffer_size(BufferSize::min())
            .rx_buffer_size(BufferSize::min())
            .parse_zero_length_strings(parse_zero_length_strings),
    )
    .decode_level(AppDecodeLevel::ObjectValues.into());

    // Create the master session
    let (master, rx) = MasterChannel::create(crate::util::channel::DEFAULT_QUEUE_SIZE);
    let core = MasterCore::new(task_config.master.tx_buffer_size);
    let mut task = MasterTask::<TestApp, MockTransport>::with_transport(
        Enabled::Yes,
        TokioClock::new(),
        core,
        LinkConfig::stream(LinkErrorMode::Discard),
        task_config,
        rx,
    );

    task.set_rx_frame_info(FrameInfo::new(
        outstation_address,
        None,
        FrameType::Data,
        PhysAddr::NONE,
    ));

    let rx_info = task.rx_frame_info();
    let (keep, stopped) = if rerunnable {
        let (keep, stopped) = oneshot::channel();
        (Some(keep), Some(stopped))
    } else {
        (None, None)
    };
    let (master_task, io_handle) = spawn_run(task, keep);

    // Create the association
    let read_events = app.read_events();
    let assoc_events = app.assoc_events();

    let association = master
        .add_association(outstation_address, config, app)
        .await
        .unwrap();

    TestHarness {
        task: master_task,
        master,
        association,
        assoc_events,
        read_events,
        io: io_handle,
        rx_info,
        stopped,
    }
}

/// A ReadHandler callback, in the order the handler received it
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) enum ReadEvent {
    BeginFragment(ReadType),
    BinaryInput,
    DoubleBitBinaryInput,
    AnalogInput,
    /// one deadband of a header, and its index
    AnalogInputDeadBand(AnalogInputDeadBand, u16),
    EndFragment(ReadType),
}

pub(crate) struct ReadEventQueue(Arc<Mutex<Vec<ReadEvent>>>);

impl ReadEventQueue {
    pub(crate) fn pop(&mut self) -> Vec<ReadEvent> {
        let mut guard = self.0.lock().unwrap();
        std::mem::take(&mut *guard)
    }

    /// How many of the callbacks received since the last [`Self::pop`] are `event`, leaving them
    /// in the queue
    pub(crate) fn count(&self, event: ReadEvent) -> usize {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|x| **x == event)
            .count()
    }
}

/// Records each ReadHandler callback as a [`ReadEvent`], and in its log if it has one
pub(crate) struct ReadEventHandler {
    events: Arc<Mutex<Vec<ReadEvent>>>,
    log: Option<Log>,
}

impl ReadEventHandler {
    pub(crate) fn new() -> Self {
        Self {
            events: Default::default(),
            log: None,
        }
    }

    pub(crate) fn events(&self) -> ReadEventQueue {
        ReadEventQueue(self.events.clone())
    }

    fn push(&mut self, event: ReadEvent) {
        self.events.lock().unwrap().push(event);
        if let Some(log) = &self.log {
            log.push(Entry::Read(event));
        }
    }
}

impl ReadHandler for ReadEventHandler {
    async fn begin_fragment(&mut self, read_type: ReadType, _header: ResponseHeader) {
        self.push(ReadEvent::BeginFragment(read_type));
    }

    async fn end_fragment(&mut self, read_type: ReadType, _header: ResponseHeader) {
        self.push(ReadEvent::EndFragment(read_type));
    }

    fn handle_binary_input(
        &mut self,
        _info: HeaderInfo,
        _iter: &mut dyn Iterator<Item = (BinaryInput, u16)>,
    ) {
        self.push(ReadEvent::BinaryInput);
    }

    fn handle_double_bit_binary_input(
        &mut self,
        _info: HeaderInfo,
        _iter: &mut dyn Iterator<Item = (DoubleBitBinaryInput, u16)>,
    ) {
        self.push(ReadEvent::DoubleBitBinaryInput);
    }

    fn handle_analog_input(
        &mut self,
        _info: HeaderInfo,
        _iter: &mut dyn Iterator<Item = (AnalogInput, u16)>,
    ) {
        self.push(ReadEvent::AnalogInput);
    }

    fn handle_analog_input_dead_band(
        &mut self,
        _info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (AnalogInputDeadBand, u16)>,
    ) {
        for (value, index) in iter {
            self.push(ReadEvent::AnalogInputDeadBand(value, index));
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) enum AssocInfoEvent {
    TaskStart(TaskType, FunctionCode, Sequence),
    TaskSuccess(TaskType, FunctionCode, Sequence),
    TaskFailure(TaskType, TaskError),
    Unsolicited(bool, Sequence),
}

pub(crate) struct AssocInfoEventQueue(Arc<Mutex<Vec<AssocInfoEvent>>>);

impl AssocInfoEventQueue {
    pub(crate) fn pop(&mut self) -> Vec<AssocInfoEvent> {
        let mut guard = self.0.lock().unwrap();
        std::mem::take(&mut *guard)
    }
}

/// A read or diagnostic callback, in one order for both
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) enum Entry {
    Read(ReadEvent),
    Info(AssocInfoEvent),
}

/// The read and diagnostic callbacks of an application, in the order they happened
#[derive(Clone, Default)]
pub(crate) struct Log(Arc<Mutex<Vec<Entry>>>);

impl Log {
    fn push(&self, entry: Entry) {
        self.0.lock().unwrap().push(entry);
    }

    pub(crate) fn pop(&self) -> Vec<Entry> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

/// How a [`TestApp`] tells the time
#[derive(Clone)]
pub(crate) enum TestTime {
    /// the system time it's given
    Clock,
    /// always [`SYSTEM_TIME`]
    Fixed,
    /// never, counting how often it's asked
    None(Arc<AtomicUsize>),
}

/// An `end_fragment` that signals `entered`, waits for `gate`, then signals `finished`
pub(crate) struct Gate {
    pub(crate) entered: oneshot::Sender<()>,
    pub(crate) gate: oneshot::Receiver<()>,
    pub(crate) finished: oneshot::Sender<()>,
}

/// The application of the tests' associations: it records its callbacks, and the tests that need it
/// change how it tells the time, hold up an `end_fragment`, or shut the master down when a task fails
pub(crate) struct TestApp {
    read: ReadEventHandler,
    info: Arc<Mutex<Vec<AssocInfoEvent>>>,
    time: TestTime,
    gate: Option<Gate>,
    shutdown_on_failure: Option<MasterChannel<TestApp>>,
}

impl TestApp {
    pub(crate) fn new() -> Self {
        Self {
            read: ReadEventHandler::new(),
            info: Default::default(),
            time: TestTime::Clock,
            gate: None,
            shutdown_on_failure: None,
        }
    }

    pub(crate) fn read_events(&self) -> ReadEventQueue {
        self.read.events()
    }

    pub(crate) fn assoc_events(&self) -> AssocInfoEventQueue {
        AssocInfoEventQueue(self.info.clone())
    }

    /// Tell the time as `time` says
    pub(crate) fn time(self, time: TestTime) -> Self {
        Self { time, ..self }
    }

    /// Also record the read and diagnostic callbacks in `log`
    pub(crate) fn log(mut self, log: Log) -> Self {
        self.read.log = Some(log);
        self
    }

    /// Hold up the first `end_fragment` at `gate`
    pub(crate) fn gate(self, gate: Gate) -> Self {
        Self {
            gate: Some(gate),
            ..self
        }
    }

    /// Shut `master` down when a task fails
    pub(crate) fn shutdown_on_failure(self, master: MasterChannel<TestApp>) -> Self {
        Self {
            shutdown_on_failure: Some(master),
            ..self
        }
    }

    fn push(&mut self, event: AssocInfoEvent) {
        self.info.lock().unwrap().push(event);
        if let Some(log) = &self.read.log {
            log.push(Entry::Info(event));
        }
    }
}

impl ReadHandler for TestApp {
    fn begin_fragment(
        &mut self,
        read_type: ReadType,
        header: ResponseHeader,
    ) -> impl Future<Output = ()> {
        self.read.begin_fragment(read_type, header)
    }

    async fn end_fragment(&mut self, read_type: ReadType, header: ResponseHeader) {
        self.read.end_fragment(read_type, header).await;
        if let Some(gate) = self.gate.take() {
            gate.entered.send(()).unwrap();
            gate.gate.await.unwrap();
            gate.finished.send(()).unwrap();
        }
    }

    fn handle_binary_input(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (BinaryInput, u16)>,
    ) {
        self.read.handle_binary_input(info, iter);
    }

    fn handle_double_bit_binary_input(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (DoubleBitBinaryInput, u16)>,
    ) {
        self.read.handle_double_bit_binary_input(info, iter);
    }

    fn handle_analog_input(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (AnalogInput, u16)>,
    ) {
        self.read.handle_analog_input(info, iter);
    }

    fn handle_analog_input_dead_band(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (AnalogInputDeadBand, u16)>,
    ) {
        self.read.handle_analog_input_dead_band(info, iter);
    }
}

impl MasterApplication for TestApp {
    type RequestReader = ReadEventHandler;
    type FileReader = TestFileReader;

    fn current_time(&self, clock_time: Option<Timestamp>) -> Option<Timestamp> {
        match &self.time {
            TestTime::Clock => clock_time,
            TestTime::Fixed => Some(SYSTEM_TIME),
            TestTime::None(count) => {
                count.fetch_add(1, Ordering::SeqCst);
                None
            }
        }
    }

    fn on_task_start(&mut self, task_type: TaskType, function: FunctionCode, seq: Sequence) {
        self.push(AssocInfoEvent::TaskStart(task_type, function, seq));
    }

    fn on_task_success(&mut self, task_type: TaskType, function: FunctionCode, seq: Sequence) {
        self.push(AssocInfoEvent::TaskSuccess(task_type, function, seq));
    }

    fn on_task_fail(&mut self, task_type: TaskType, error: TaskError) {
        self.push(AssocInfoEvent::TaskFailure(task_type, error));
        if let Some(master) = &self.shutdown_on_failure {
            master.shutdown();
        }
    }

    fn on_unsolicited_response(&mut self, is_duplicate: bool, seq: Sequence) {
        self.push(AssocInfoEvent::Unsolicited(is_duplicate, seq));
    }
}

/// The file reader of [`TestApp`]
pub(crate) enum TestFileReader {
    /// records what it's told
    Recording(RecordingReader),
    /// records what it's told, holding the first block it receives until the sender of its
    /// receiver sends or is dropped
    Held(RecordingReader, Option<oneshot::Receiver<()>>),
    /// records its tag in a shared list when it's aborted
    Tagged(char, Arc<Mutex<Vec<(char, FileError)>>>),
}

impl From<RecordingReader> for TestFileReader {
    fn from(reader: RecordingReader) -> Self {
        Self::Recording(reader)
    }
}

impl FileReader for TestFileReader {
    fn opened(&mut self, size: u32) -> FileAction {
        match self {
            Self::Recording(reader) | Self::Held(reader, _) => reader.opened(size),
            Self::Tagged(..) => FileAction::Continue,
        }
    }

    async fn block_received(&mut self, block_num: u32, data: &[u8]) -> FileAction {
        match self {
            Self::Recording(reader) => reader.block_received(block_num, data).await,
            Self::Held(reader, release) => {
                if let Some(release) = release.take() {
                    // released either way
                    drop(release.await);
                }
                reader.block_received(block_num, data).await
            }
            Self::Tagged(..) => FileAction::Continue,
        }
    }

    fn aborted(&mut self, err: FileError) {
        match self {
            Self::Recording(reader) | Self::Held(reader, _) => reader.aborted(err),
            Self::Tagged(tag, aborts) => aborts.lock().unwrap().push((*tag, err)),
        }
    }

    fn completed(&mut self) {
        match self {
            Self::Recording(reader) | Self::Held(reader, _) => reader.completed(),
            Self::Tagged(..) => {}
        }
    }
}

pub(crate) struct TestHarness {
    pub(crate) task: JoinHandle<RunError>,
    pub(crate) master: MasterChannel<TestApp>,
    pub(crate) association: AssociationHandle<TestApp>,
    pub(crate) assoc_events: AssocInfoEventQueue,
    pub(crate) read_events: ReadEventQueue,
    pub(crate) io: sfio_tokio_mock_io::Handle,
    rx_info: RxFrameInfo,
    /// the master once its run ends, if the harness is rerunnable
    stopped: Option<oneshot::Receiver<MasterTask<TestApp, MockTransport>>>,
}

impl TestHarness {
    /// Set the link address that the fragments read after this appear to come from
    pub(crate) fn set_source(&self, source: EndpointAddress) {
        self.rx_info.set(FrameInfo::new(
            source,
            None,
            FrameType::Data,
            PhysAddr::NONE,
        ));
    }

    /// Wait for the master's run to end and run it again on a new mock I/O, as the channel does when
    /// it reconnects or is enabled again, returning the error that ended the run. Requires a harness
    /// from [`create_rerunnable_association`]
    pub(crate) async fn run_again(&mut self) -> RunError {
        let err = (&mut self.task).await.unwrap();
        let stopped = self.stopped.take().expect("the harness isn't rerunnable");
        let task = stopped.await.unwrap();
        let (keep, stopped) = oneshot::channel();
        (self.task, self.io) = spawn_run(task, Some(keep));
        self.stopped = Some(stopped);
        err
    }

    pub(crate) async fn expect_write(&mut self, expected: Vec<u8>) {
        assert_eq!(
            self.io.next_event().await,
            sfio_tokio_mock_io::Event::Write(expected)
        );
    }

    pub(crate) fn assert_no_events(&mut self) {
        assert_eq!(self.io.pop_event(), None);
    }

    pub(crate) async fn pop_write(&mut self) -> Vec<u8> {
        match self.io.next_event().await {
            sfio_tokio_mock_io::Event::Write(data) => data,
            x => panic!("expected a write, but got: {x:?}"),
        }
    }

    pub(crate) async fn expect_write_and_respond(&mut self, expected: Vec<u8>, response: Vec<u8>) {
        self.expect_write(expected).await;
        self.process_response(response).await;
    }

    pub(crate) async fn read_and_expect_write(&mut self, read: Vec<u8>, expected: Vec<u8>) {
        self.process_response(read).await;
        self.expect_write(expected).await;
    }

    pub(crate) async fn process_response(&mut self, data: Vec<u8>) {
        self.io.read(&data);
        assert_eq!(self.io.next_event().await, sfio_tokio_mock_io::Event::Read);
    }

    /// Check the time elapsed on the paused clock, allowing for tokio rounding each timer up to the
    /// next millisecond
    pub(crate) fn assert_elapsed(since: tokio::time::Instant, expected: std::time::Duration) {
        let elapsed = since.elapsed();
        assert!(
            elapsed >= expected
                && elapsed.saturating_sub(expected) < std::time::Duration::from_millis(10),
            "expected {expected:?}, elapsed {elapsed:?}"
        );
    }

    /// Every message sent before this returns has been processed by the master task
    pub(crate) async fn barrier(&mut self) {
        barrier(&mut self.master).await;
    }

    /// Nothing happens on the mock I/O for `duration`
    pub(crate) async fn expect_idle_for(&mut self, duration: Duration) {
        expect_idle_for(&mut self.io, duration).await;
    }

    /// Expect the master to write `expected` within 5 seconds
    pub(crate) async fn expect_write_soon(&mut self, expected: Vec<u8>) {
        self.expect_write_within(Duration::from_secs(5), expected)
            .await;
    }

    /// Expect the master to write `expected` within `duration`, failing instead of waiting forever
    /// if it never does
    pub(crate) async fn expect_write_within(&mut self, duration: Duration, expected: Vec<u8>) {
        tokio::time::timeout(duration, self.expect_write(expected))
            .await
            .expect("the master did not send the request");
    }
}

/// Every message sent to `master` before this returns has been processed by the master task
pub(crate) async fn barrier<A: MasterApplication>(master: &mut MasterChannel<A>) {
    master.get_decode_level().await.unwrap();
}

/// Nothing happens on `io` for `duration`
pub(crate) async fn expect_idle_for(io: &mut sfio_tokio_mock_io::Handle, duration: Duration) {
    let next = tokio::time::timeout(duration, io.next_event()).await;
    assert_eq!(next.ok(), None);
}
