// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use crate::link::EndpointAddress;
use core::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crate::app::measurement::{
    AnalogInput, AnalogInputDeadBand, BinaryInput, DoubleBitBinaryInput,
};
use crate::app::{FunctionCode, ResponseHeader, Sequence, Timestamp};
use crate::master::test_fixtures::SYSTEM_TIME;
use crate::master::tests::file::RecordingReader;
use crate::master::{
    FileAction, FileError, FileReader, HeaderInfo, MasterApplication, ReadAction, ReadHandler,
    ReadType, TaskError, TaskType,
};

use super::{
    AssocInfoEvent, AssocInfoEventQueue, ReadActionSwitch, ReadEvent, ReadEventHandler,
    ReadEventQueue,
};

/// the address of a second outstation, for tests with two associations
pub(crate) const OTHER: EndpointAddress = EndpointAddress::raw(2048);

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
    pub(super) fn push(&self, entry: Entry) {
        self.0.lock().unwrap().push(entry);
    }

    pub(crate) fn pop(&self) -> Vec<Entry> {
        core::mem::take(&mut *self.0.lock().unwrap())
    }
}

/// How a [`TestApp`] tells the time
#[derive(Clone)]
pub(crate) enum TestTime {
    /// the system time it's given
    Clock,
    /// always [`SYSTEM_TIME`]
    Fixed,
    /// always this time
    At(Timestamp),
    /// never, counting how often it's asked
    None(Arc<AtomicUsize>),
}

/// The application of the tests' associations: it records its callbacks, and the tests that need it
/// change how it tells the time
pub(crate) struct TestApp {
    read: ReadEventHandler,
    info: Arc<Mutex<Vec<AssocInfoEvent>>>,
    time: TestTime,
}

impl TestApp {
    pub(crate) fn new() -> Self {
        Self {
            read: ReadEventHandler::new(),
            info: Default::default(),
            time: TestTime::Clock,
        }
    }

    pub(crate) fn read_events(&self) -> ReadEventQueue {
        self.read.events()
    }

    /// The switch that sets what its read handler returns from `end_fragment`
    pub(crate) fn read_action(&self) -> ReadActionSwitch {
        self.read.action()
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

    fn end_fragment(
        &mut self,
        read_type: ReadType,
        header: ResponseHeader,
    ) -> impl Future<Output = ReadAction> {
        self.read.end_fragment(read_type, header)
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
            TestTime::At(time) => Some(*time),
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
    }

    fn on_unsolicited_response(&mut self, is_duplicate: bool, seq: Sequence) {
        self.push(AssocInfoEvent::Unsolicited(is_duplicate, seq));
    }
}

/// The file reader of [`TestApp`]
pub(crate) enum TestFileReader {
    /// records what it's told
    Recording(RecordingReader),
}

impl From<RecordingReader> for TestFileReader {
    fn from(reader: RecordingReader) -> Self {
        Self::Recording(reader)
    }
}

impl FileReader for TestFileReader {
    fn opened(&mut self, size: u32) -> FileAction {
        match self {
            Self::Recording(reader) => reader.opened(size),
        }
    }

    async fn block_received(&mut self, block_num: u32, data: &[u8]) -> FileAction {
        match self {
            Self::Recording(reader) => reader.block_received(block_num, data).await,
        }
    }

    fn aborted(&mut self, err: FileError) {
        match self {
            Self::Recording(reader) => reader.aborted(err),
        }
    }

    fn completed(&mut self) {
        match self {
            Self::Recording(reader) => reader.completed(),
        }
    }
}
