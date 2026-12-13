// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::oneshot;

use crate::app::measurement::AnalogInput;
use crate::app::{FunctionCode, ResponseHeader, Sequence, Timestamp};
use crate::master::tests::harness::{
    AssocInfoEvent, AssocInfoEventQueue, ReadEventHandler, ReadEventQueue, TestFileReader,
};
use crate::master::{
    HeaderInfo, MasterApplication, MasterChannel, ReadAction, ReadHandler, ReadType, TaskError,
    TaskType,
};

/// The system time an application with [`TestTime::Fixed`] reports
pub(crate) const SYSTEM_TIME: Timestamp = Timestamp::new(1_700_000_000_000);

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
    }
}

impl ReadHandler for TestApp {
    async fn begin_fragment(&mut self, read_type: ReadType, header: ResponseHeader) {
        self.read.begin_fragment(read_type, header).await;
    }

    async fn end_fragment(&mut self, read_type: ReadType, header: ResponseHeader) -> ReadAction {
        let action = self.read.end_fragment(read_type, header).await;
        if let Some(gate) = self.gate.take() {
            gate.entered.send(()).unwrap();
            gate.gate.await.unwrap();
            gate.finished.send(()).unwrap();
        }
        action
    }

    fn handle_analog_input(
        &mut self,
        info: HeaderInfo,
        iter: &mut dyn Iterator<Item = (AnalogInput, u16)>,
    ) {
        self.read.handle_analog_input(info, iter);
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
        self.push(AssocInfoEvent::TaskStart(task_type, function, seq.value()));
    }

    fn on_task_success(&mut self, task_type: TaskType, function: FunctionCode, seq: Sequence) {
        self.push(AssocInfoEvent::TaskSuccess(
            task_type,
            function,
            seq.value(),
        ));
    }

    fn on_task_fail(&mut self, task_type: TaskType, error: TaskError) {
        self.push(AssocInfoEvent::TaskFailure(task_type, error));
        if let Some(master) = &self.shutdown_on_failure {
            master.shutdown();
        }
    }

    fn on_unsolicited_response(&mut self, is_duplicate: bool, seq: Sequence) {
        self.push(AssocInfoEvent::Unsolicited(is_duplicate, seq.value()));
    }
}
