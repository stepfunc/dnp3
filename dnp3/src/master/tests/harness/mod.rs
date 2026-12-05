// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::oneshot;

use crate::app::measurement::{
    AnalogInput, AnalogInputDeadBand, BinaryInput, DoubleBitBinaryInput,
};
use crate::app::{FunctionCode, ResponseHeader, Sequence, Timestamp};
use crate::master::test_fixtures::SYSTEM_TIME;
use crate::master::tests::file::RecordingReader;
use crate::master::{
    FileAction, FileError, FileReader, HeaderInfo, MasterApplication, MasterChannel, ReadHandler,
    ReadType, TaskError, TaskType,
};

pub(crate) mod link;
pub(crate) mod requests;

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

    /// How many callbacks were received since the last [`Self::pop`]
    pub(crate) fn len(&self) -> usize {
        self.0.lock().unwrap().len()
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

/// The start and success of each default startup task, the first with sequence number `seq`
pub(crate) fn startup_events(seq: u8) -> Vec<AssocInfoEvent> {
    [
        (
            TaskType::DisableUnsolicited,
            FunctionCode::DisableUnsolicited,
        ),
        (TaskType::StartupIntegrity, FunctionCode::Read),
        (TaskType::EnableUnsolicited, FunctionCode::EnableUnsolicited),
    ]
    .into_iter()
    .zip(seq..)
    .flat_map(|((task, function), seq)| {
        let seq = Sequence::new(seq);
        [
            AssocInfoEvent::TaskStart(task, function, seq),
            AssocInfoEvent::TaskSuccess(task, function, seq),
        ]
    })
    .collect()
}

pub(crate) struct AssocInfoEventQueue(Arc<Mutex<Vec<AssocInfoEvent>>>);

impl AssocInfoEventQueue {
    pub(crate) fn pop(&mut self) -> Vec<AssocInfoEvent> {
        let mut guard = self.0.lock().unwrap();
        std::mem::take(&mut *guard)
    }

    /// How many callbacks were received since the last [`Self::pop`]
    pub(crate) fn len(&self) -> usize {
        self.0.lock().unwrap().len()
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

/// Every message sent to `master` before this returns has been processed by the master task
pub(crate) async fn barrier<A: MasterApplication>(master: &mut MasterChannel<A>) {
    master.get_decode_level().await.unwrap();
}
