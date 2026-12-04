// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Checks of the master core driven directly, without the Tokio driver

use std::cell::Cell;
use std::future::Future;
use std::pin::pin;
use std::rc::Rc;
use std::task::Poll;
use std::time::Duration;

use scursor::WriteCursor;
use tokio::sync::oneshot;

use super::core::{MasterCore, Output, Running};
use crate::app::format::free_format::FreeFormat;
use crate::app::format::write::HeaderWriter;
use crate::app::gen::count::CountVariation;
use crate::app::parse::options::ParseOptions;
use crate::app::parse::parser::ParsedFragment;
use crate::app::{
    BufferSize, FileStatus, FunctionCode, Group70Var4, Group70Var5, ResponseHeader, RetryStrategy,
    Timestamp,
};
use crate::link::EndpointAddress;
use crate::master::association::{AssociationConfig, AssociationMap};
use crate::master::build_task;
use crate::master::error::{TaskErrorKind, TimeSyncError};
use crate::master::messages::AssociationMsgType;
use crate::master::promise::Promise;
use crate::master::request::TimeSyncProcedure;
use crate::master::tasks::QueuedTask;
use crate::master::test_fixtures::{fragment_addr, null};
use crate::master::{
    FileAction, FileError, FileReadConfig, FileReader, MasterApplication, NoReader, ReadHandler,
    ReadType, TaskError, TaskType,
};
use crate::transport::{Outbound, TransportResponse};
use crate::util::clock::{MonotonicClock, MonotonicTime, Now};
use crate::util::test_support::poll_once;

const OUTSTATION: EndpointAddress = EndpointAddress::raw(1024);
const HANDLE: u32 = 7;

/// A clock whose monotonic and wall times change only when told to
struct TestClock {
    now: Cell<MonotonicTime>,
    wall: Cell<Option<Timestamp>>,
}

impl TestClock {
    fn new() -> Self {
        Self::with_wall_time(None)
    }

    fn with_wall_time(wall: Option<Timestamp>) -> Self {
        Self {
            now: Cell::new(MonotonicTime::from_elapsed(Duration::ZERO)),
            wall: Cell::new(wall),
        }
    }

    fn advance(&self, delay: Duration) {
        self.now.set(self.now.get().saturating_add(delay));
    }
}

impl MonotonicClock for TestClock {
    fn now(&self) -> MonotonicTime {
        self.now.get()
    }

    fn wall_time(&self) -> Option<Timestamp> {
        self.wall.get()
    }
}

/// A core with one quiet association, whose application is `app`
fn core<A: MasterApplication, C: MonotonicClock>(app: A, clock: C) -> MasterCore<A, C> {
    core_with(app, clock, AssociationConfig::quiet())
}

/// A core with one association with `config`, whose application is `app`
fn core_with<A: MasterApplication, C: MonotonicClock>(
    app: A,
    clock: C,
    config: AssociationConfig,
) -> MasterCore<A, C> {
    let mut associations = AssociationMap::with_clock(clock);
    associations
        .register(fragment_addr(OUTSTATION), config, app)
        .unwrap();
    MasterCore::new(BufferSize::min(), associations)
}

/// Queue a user request on the core's association
fn queue<A: MasterApplication, C: MonotonicClock>(
    core: &mut MasterCore<A, C>,
    task: QueuedTask<A>,
) {
    let now = Now::read(core.associations().clock());
    let Ok(association) = core.associations().get_mut(OUTSTATION) else {
        panic!("no association");
    };
    association.process_message(now, AssociationMsgType::QueueTask(task), true);
}

/// A response with sequence `seq` that carries one free-format object
fn response<T: FreeFormat>(seq: u8, object: &T) -> Vec<u8> {
    let mut buffer = [0; 64];
    let mut cursor = WriteCursor::new(&mut buffer);
    cursor.write_bytes(&[0xC0 | seq, 0x81, 0x00, 0x00]).unwrap();
    HeaderWriter::new(&mut cursor)
        .write_free_format(object)
        .unwrap();
    cursor.written().to_vec()
}

/// The OPEN response that grants the file
fn open_response(seq: u8) -> Vec<u8> {
    response(
        seq,
        &Group70Var4 {
            file_handle: HANDLE,
            file_size: 3,
            max_block_size: 64,
            request_id: 0,
            status_code: FileStatus::Success,
            text: "",
        },
    )
}

/// The READ response with the file's one block
fn last_block_response(seq: u8) -> Vec<u8> {
    response(
        seq,
        &Group70Var5 {
            file_handle: HANDLE,
            block_number: 0x8000_0000,
            file_data: b"abc",
        },
    )
}

/// Write the request the running task staged
fn send<A: MasterApplication, C: MonotonicClock>(running: &mut Running<'_, A, C>) {
    match running.poll() {
        Output::Transmit(tx) => tx.sent(),
        Output::Wait(_) | Output::Schedule => panic!("nothing to transmit"),
    }
}

/// Pass the outstation's fragment to the running task, which handles it in one poll
fn receive<A: MasterApplication, C: MonotonicClock>(
    running: &mut Running<'_, A, C>,
    fragment: &[u8],
) {
    let response = ParsedFragment::parse(ParseOptions::default(), fragment)
        .unwrap()
        .to_response()
        .unwrap();
    let input = TransportResponse::Response(fragment_addr(OUTSTATION), response);
    let fut = pin!(running.handle_input(input));
    assert!(matches!(poll_once(fut), Poll::Ready(())));
}

/// Neither `Send` nor `'static`, and holds `!Send` state across an await
struct LocalReader<'a> {
    blocks: Rc<Cell<usize>>,
    data: &'a mut Vec<u8>,
}

impl ReadHandler for LocalReader<'_> {
    async fn begin_fragment(&mut self, _read_type: ReadType, _header: ResponseHeader) {
        let blocks = self.blocks.clone();
        std::future::ready(()).await;
        drop(blocks);
    }
}

impl FileReader for LocalReader<'_> {
    fn opened(&mut self, _size: u32) -> FileAction {
        FileAction::Continue
    }

    async fn block_received(&mut self, _block_num: u32, data: &[u8]) -> FileAction {
        let blocks = self.blocks.clone();
        std::future::ready(()).await;
        blocks.set(blocks.get().saturating_add(1));
        self.data.extend_from_slice(data);
        FileAction::Continue
    }

    fn aborted(&mut self, _err: FileError) {}

    fn completed(&mut self) {}
}

/// Neither `Send` nor `'static`, holds `!Send` state across an await, and reads with
/// [`LocalReader`]s
struct LocalApplication<'a> {
    fragments: Rc<Cell<usize>>,
    log: &'a mut Vec<ReadType>,
}

impl ReadHandler for LocalApplication<'_> {
    async fn end_fragment(&mut self, read_type: ReadType, _header: ResponseHeader) {
        let fragments = self.fragments.clone();
        std::future::ready(()).await;
        fragments.set(fragments.get().saturating_add(1));
        self.log.push(read_type);
    }
}

impl<'a> MasterApplication for LocalApplication<'a> {
    type RequestReader = LocalReader<'a>;
    type FileReader = LocalReader<'a>;
}

/// An unsolicited response with sequence `seq` and no objects
fn null_unsolicited(seq: u8) -> Vec<u8> {
    vec![0xD0 | seq, 0x82, 0x00, 0x00]
}

// a build check: a `Send` or `'static` bound left on the core, on the application or its readers,
// or on the futures of their callbacks or of a response task stops this from compiling
#[test]
fn core_runs_a_borrowed_application_and_reader_that_are_not_send() {
    let clock = TestClock::new();
    let blocks = Rc::new(Cell::new(0));
    let fragments = Rc::new(Cell::new(0));
    let mut data = Vec::new();
    let mut log = Vec::new();
    {
        let reader = LocalReader {
            blocks: blocks.clone(),
            data: &mut data,
        };
        let app = LocalApplication {
            fragments: fragments.clone(),
            log: &mut log,
        };
        let mut core = core(app, &clock);
        let task =
            build_task::read_file("f.txt".to_string(), FileReadConfig::default(), reader, None);
        queue(&mut core, task.into());

        let (mut running, _span) = core.schedule();
        send(&mut running);
        receive(&mut running, &open_response(0));
        send(&mut running);
        receive(&mut running, &last_block_response(1));
        // the unsolicited response reaches the application while the read waits for its CLOSE
        send(&mut running);
        receive(&mut running, &null_unsolicited(0));
    }
    assert_eq!(blocks.get(), 1);
    assert_eq!(data, b"abc");
    assert_eq!(fragments.get(), 1);
    assert_eq!(log, [ReadType::Unsolicited]);
}

/// A reader that holds a large value, so a task that holds it inline is large
struct LargeReader([u8; 256]);

impl ReadHandler for LargeReader {}

impl FileReader for LargeReader {
    fn opened(&mut self, _size: u32) -> FileAction {
        FileAction::Continue
    }

    fn block_received(
        &mut self,
        _block_num: u32,
        _data: &[u8],
    ) -> impl Future<Output = FileAction> {
        std::future::ready(FileAction::Continue)
    }

    fn aborted(&mut self, _err: FileError) {}

    fn completed(&mut self) {}
}

/// An application whose readers are [`LargeReader`]s, and whose callbacks are ready at once
struct LargeReaders;

impl ReadHandler for LargeReaders {}

impl MasterApplication for LargeReaders {
    type RequestReader = LargeReader;
    type FileReader = LargeReader;
}

/// The most the future of `handle_input` may take for an application whose callbacks are ready at
/// once, as the bindings' are: what it took before the application became a type parameter. The
/// readers' size doesn't count, so a large one can't make every input's future larger
const HANDLE_INPUT_FUTURE_BUDGET: usize = 2672;

#[test]
fn handle_input_future_fits_its_budget() {
    let clock = TestClock::new();
    let mut core = core(LargeReaders, &clock);
    let (mut running, _span) = core.schedule();
    let fragment = open_response(0);
    let response = ParsedFragment::parse(ParseOptions::default(), &fragment)
        .unwrap()
        .to_response()
        .unwrap();
    let fut = running.handle_input(TransportResponse::Response(
        fragment_addr(OUTSTATION),
        response,
    ));
    let size = std::mem::size_of_val(&fut);
    assert!(size <= HANDLE_INPUT_FUTURE_BUDGET, "{size} bytes");
}

/// Wall times for a scripted clock, unlike the system time
const FIRST_WALL_TIME: Timestamp = Timestamp::new(1_000_000);
const SECOND_WALL_TIME: Timestamp = Timestamp::new(2_000_000);

/// Queue a time sync with `procedure`, returning the receiver of its outcome
fn queue_time_sync<A: MasterApplication, C: MonotonicClock>(
    core: &mut MasterCore<A, C>,
    procedure: TimeSyncProcedure,
) -> oneshot::Receiver<Result<(), TimeSyncError>> {
    let (promise, rx) = Promise::one_shot();
    queue(core, build_task::synchronize_time(procedure, promise));
    rx
}

/// Write the request the running task staged, returning its function and the time it carries, if
/// it carries one
fn send_request<A: MasterApplication, C: MonotonicClock>(
    running: &mut Running<'_, A, C>,
) -> (FunctionCode, Option<Timestamp>) {
    let Output::Transmit(tx) = running.poll() else {
        panic!("nothing to transmit");
    };
    let Outbound::Fragment { bytes, .. } = tx.outbound() else {
        panic!("not a fragment");
    };
    let request = ParsedFragment::parse(ParseOptions::default(), bytes)
        .unwrap()
        .to_request()
        .unwrap();
    let header = request.objects.ok().and_then(|x| x.get_only_header().ok());
    let time = match header.as_ref().and_then(|x| x.count()) {
        Some(CountVariation::Group50Var1(seq)) => seq.single().map(|x| x.time),
        Some(CountVariation::Group50Var3(seq)) => seq.single().map(|x| x.time),
        _ => None,
    };
    let function = request.header.function;
    tx.sent();
    (function, time)
}

/// The response with sequence `seq` to a delay measurement, with the outstation's delay
fn delay_response(seq: u8, delay_ms: u16) -> Vec<u8> {
    let [low, high] = delay_ms.to_le_bytes();
    vec![0xC0 | seq, 0x81, 0x00, 0x00, 52, 2, 0x07, 0x01, low, high]
}

/// An empty response with sequence `seq`
fn empty_response(seq: u8) -> Vec<u8> {
    vec![0xC0 | seq, 0x81, 0x00, 0x00]
}

// catches a time sync that reuses the wall time it read at the start, or gives the application a
// time that isn't the clock's
#[test]
fn non_lan_time_sync_writes_the_wall_time_read_after_the_delay_measurement() {
    let clock = TestClock::with_wall_time(Some(FIRST_WALL_TIME));
    let mut core = core(null(), &clock);
    let _rx = queue_time_sync(&mut core, TimeSyncProcedure::NonLan);
    let (mut running, _span) = core.schedule();

    assert_eq!(
        send_request(&mut running),
        (FunctionCode::DelayMeasure, None)
    );
    clock.wall.set(Some(SECOND_WALL_TIME));
    clock.advance(Duration::from_millis(200));
    receive(&mut running, &delay_response(0, 100));
    // half of the 200 ms round trip less the outstation's 100 ms
    let expected = SECOND_WALL_TIME.checked_add(Duration::from_millis(50));
    assert_eq!(send_request(&mut running), (FunctionCode::Write, expected));
}

// catches a time sync that keeps the wall time it read at the start instead of reading the clock
// again after the delay measurement
#[test]
fn non_lan_time_sync_fails_when_the_clock_has_no_wall_time_after_the_delay_measurement() {
    let clock = TestClock::with_wall_time(Some(FIRST_WALL_TIME));
    let mut core = core(null(), &clock);
    let mut rx = queue_time_sync(&mut core, TimeSyncProcedure::NonLan);
    let (mut running, _span) = core.schedule();

    assert_eq!(
        send_request(&mut running),
        (FunctionCode::DelayMeasure, None)
    );
    clock.wall.set(None);
    clock.advance(Duration::from_millis(200));
    receive(&mut running, &delay_response(0, 100));
    assert_eq!(
        rx.try_recv().unwrap(),
        Err(TaskErrorKind::SystemTimeNotAvailable.into())
    );
}

// catches a LAN time sync that records the system time instead of the clock's wall time, reads
// the clock again at the response, or corrects the recorded time for the time since
#[test]
fn lan_time_sync_records_the_wall_time_of_the_clock() {
    let clock = TestClock::with_wall_time(Some(FIRST_WALL_TIME));
    let mut core = core(null(), &clock);
    let _rx = queue_time_sync(&mut core, TimeSyncProcedure::Lan);
    let (mut running, _span) = core.schedule();

    assert_eq!(
        send_request(&mut running),
        (FunctionCode::RecordCurrentTime, None)
    );
    clock.advance(Duration::from_millis(200));
    clock.wall.set(Some(SECOND_WALL_TIME));
    receive(&mut running, &empty_response(0));
    assert_eq!(
        send_request(&mut running),
        (FunctionCode::Write, Some(FIRST_WALL_TIME))
    );
}

// catches a direct write that sends the system time instead of the clock's wall time
#[test]
fn direct_write_time_sync_writes_the_wall_time_of_the_clock() {
    let clock = TestClock::with_wall_time(Some(FIRST_WALL_TIME));
    let mut core = core(null(), &clock);
    let _rx = queue_time_sync(&mut core, TimeSyncProcedure::DirectWriteAbsTime);
    let (mut running, _span) = core.schedule();

    assert_eq!(
        send_request(&mut running),
        (FunctionCode::Write, Some(FIRST_WALL_TIME))
    );
}

/// An application that takes `delay` on the master's clock to handle a task's failure
struct SlowFailures<'a> {
    clock: &'a TestClock,
    delay: Duration,
}

impl ReadHandler for SlowFailures<'_> {}

impl MasterApplication for SlowFailures<'_> {
    type RequestReader = NoReader;
    type FileReader = NoReader;

    fn on_task_fail(&mut self, _task_type: TaskType, _error: TaskError) {
        self.clock.advance(self.delay);
    }
}

// catches a time sync that fails to start, and arms its retry from the time read before the
// application's callbacks rather than after them
#[test]
fn a_time_sync_that_fails_to_start_retries_from_after_the_callbacks() {
    // without a wall time, the time sync fails to start
    let clock = TestClock::new();
    let app = SlowFailures {
        clock: &clock,
        delay: Duration::from_secs(5),
    };
    let retry = Duration::from_secs(1);
    let config = AssociationConfig::quiet()
        .auto_time_sync(Some(TimeSyncProcedure::Lan))
        .auto_tasks_retry_strategy(RetryStrategy::new(retry, retry));
    let mut core = core_with(app, &clock, config);
    let Ok(association) = core.associations().get_mut(OUTSTATION) else {
        panic!("no association");
    };
    association.on_need_time_observed();

    let (mut running, _span) = core.schedule();
    let Output::Wait(deadline) = running.poll() else {
        panic!("not waiting");
    };
    let after_callbacks = MonotonicTime::from_elapsed(Duration::from_secs(5));
    assert_eq!(deadline, Some(after_callbacks.saturating_add(retry)));
}
