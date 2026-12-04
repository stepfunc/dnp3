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
use tokio::sync::oneshot::error::TryRecvError;

use super::core::{MasterCore, Output};
use crate::app::control::{Group12Var1, OpType};
use crate::app::format::free_format::FreeFormat;
use crate::app::format::write::HeaderWriter;
use crate::app::gen::count::CountVariation;
use crate::app::parse::options::ParseOptions;
use crate::app::parse::parser::ParsedFragment;
use crate::app::{
    BufferSize, FileStatus, FunctionCode, Group70Var4, Group70Var5, ResponseHeader, RetryStrategy,
    Sequence, Timeout, Timestamp, Variation,
};
use crate::link::EndpointAddress;
use crate::master::association::{AssociationConfig, AssociationMap};
use crate::master::build_task;
use crate::master::error::{BadEncoding, TaskErrorKind, TimeSyncError};
use crate::master::messages::AssociationMsgType;
use crate::master::promise::Promise;
use crate::master::request::{
    Classes, CommandBuilder, CommandSupport, ReadRequest, TimeSyncProcedure,
};
use crate::master::tasks::QueuedTask;
use crate::master::test_fixtures::{fragment_addr, null};
use crate::master::{
    FileAction, FileError, FileReadConfig, FileReader, MasterApplication, NoReader, ReadHandler,
    ReadType, TaskError, TaskType,
};
use crate::transport::{Outbound, TransportResponse};
use crate::util::clock::{MonotonicTime, Now};
use crate::util::test_support::poll_once;

const OUTSTATION: EndpointAddress = EndpointAddress::raw(1024);
const HANDLE: u32 = 7;

/// The time the tests start at
const START: Now = Now {
    monotonic: MonotonicTime::from_elapsed(Duration::ZERO),
    wall: None,
};

/// The time `delay` after [`START`]
fn after(delay: Duration) -> Now {
    Now {
        monotonic: START.monotonic.saturating_add(delay),
        wall: None,
    }
}

/// A clock whose monotonic and wall times change only when told to, for tests whose callbacks
/// take time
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
            now: Cell::new(START.monotonic),
            wall: Cell::new(wall),
        }
    }

    fn advance(&self, delay: Duration) {
        self.now.set(self.now.get().saturating_add(delay));
    }

    /// The time to pass the core
    fn now(&self) -> Now {
        Now {
            monotonic: self.now.get(),
            wall: self.wall.get(),
        }
    }
}

/// A core with one quiet association, whose application is `app`
fn core<A: MasterApplication>(app: A) -> MasterCore<A> {
    core_with(app, AssociationConfig::quiet())
}

/// A core with one association with `config`, whose application is `app`
fn core_with<A: MasterApplication>(app: A, config: AssociationConfig) -> MasterCore<A> {
    let mut associations = AssociationMap::new();
    associations
        .register(fragment_addr(OUTSTATION), config, app, START)
        .unwrap();
    MasterCore::new(BufferSize::min(), associations)
}

/// Queue a user request on the core's association
fn queue<A: MasterApplication>(core: &mut MasterCore<A>, task: QueuedTask<A>) {
    let Ok(association) = core.associations().get_mut(OUTSTATION) else {
        panic!("no association");
    };
    association.process_message(START, AssociationMsgType::QueueTask(task), true);
}

/// What a poll returned, leaving any transmission staged
#[derive(Debug, PartialEq)]
enum Polled {
    Transmit,
    Wait(Option<MonotonicTime>),
    Repoll,
}

/// Poll the core at `now`, without writing what it stages
fn poll<A: MasterApplication>(core: &mut MasterCore<A>, now: Now) -> Polled {
    match core.poll(now) {
        Output::Transmit(_) => Polled::Transmit,
        Output::Wait(deadline) => Polled::Wait(deadline),
        Output::Repoll => Polled::Repoll,
    }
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

/// Write the request the core staged at `now`
fn send<A: MasterApplication>(core: &mut MasterCore<A>, now: Now) {
    match core.poll(now) {
        Output::Transmit(tx) => tx.sent(now),
        Output::Wait(_) | Output::Repoll => panic!("nothing to transmit"),
    }
}

/// The outstation's fragment, as the transport passes it on
fn from_outstation(fragment: &[u8]) -> TransportResponse<'_> {
    let response = ParsedFragment::parse(ParseOptions::default(), fragment)
        .unwrap()
        .to_response()
        .unwrap();
    TransportResponse::Response(fragment_addr(OUTSTATION), response)
}

/// Pass the outstation's fragment to the core at `now`, which handles it in one poll
fn receive<A: MasterApplication>(core: &mut MasterCore<A>, fragment: &[u8], now: Now) {
    let fut = pin!(core.handle_input(from_outstation(fragment), now));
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
        let mut core = core(app);
        let task =
            build_task::read_file("f.txt".to_string(), FileReadConfig::default(), reader, None);
        queue(&mut core, task.into());

        send(&mut core, START);
        receive(&mut core, &open_response(0), START);
        send(&mut core, START);
        receive(&mut core, &last_block_response(1), START);
        // the unsolicited response reaches the application while the read waits for its CLOSE
        send(&mut core, START);
        receive(&mut core, &null_unsolicited(0), START);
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
    let mut core = core(LargeReaders);
    let fragment = open_response(0);
    let fut = core.handle_input(from_outstation(&fragment), START);
    let size = std::mem::size_of_val(&fut);
    assert!(size <= HANDLE_INPUT_FUTURE_BUDGET, "{size} bytes");
}

/// Wall times for a scripted clock, unlike the system time
const FIRST_WALL_TIME: Timestamp = Timestamp::new(1_000_000);
const SECOND_WALL_TIME: Timestamp = Timestamp::new(2_000_000);

/// Queue a time sync with `procedure`, returning the receiver of its outcome
fn queue_time_sync<A: MasterApplication>(
    core: &mut MasterCore<A>,
    procedure: TimeSyncProcedure,
) -> oneshot::Receiver<Result<(), TimeSyncError>> {
    let (promise, rx) = Promise::one_shot();
    queue(core, build_task::synchronize_time(procedure, promise));
    rx
}

/// Write the request the core staged at `now`, returning its function and the time it carries,
/// if it carries one
fn send_request<A: MasterApplication>(
    core: &mut MasterCore<A>,
    now: Now,
) -> (FunctionCode, Option<Timestamp>) {
    let Output::Transmit(tx) = core.poll(now) else {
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
    tx.sent(now);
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
    let mut core = core(null());
    let _rx = queue_time_sync(&mut core, TimeSyncProcedure::NonLan);

    assert_eq!(
        send_request(&mut core, clock.now()),
        (FunctionCode::DelayMeasure, None)
    );
    clock.wall.set(Some(SECOND_WALL_TIME));
    clock.advance(Duration::from_millis(200));
    receive(&mut core, &delay_response(0, 100), clock.now());
    // half of the 200 ms round trip less the outstation's 100 ms
    let expected = SECOND_WALL_TIME.checked_add(Duration::from_millis(50));
    assert_eq!(
        send_request(&mut core, clock.now()),
        (FunctionCode::Write, expected)
    );
}

// catches a time sync that keeps the wall time it read at the start instead of reading the clock
// again after the delay measurement
#[test]
fn non_lan_time_sync_fails_when_the_clock_has_no_wall_time_after_the_delay_measurement() {
    let clock = TestClock::with_wall_time(Some(FIRST_WALL_TIME));
    let mut core = core(null());
    let mut rx = queue_time_sync(&mut core, TimeSyncProcedure::NonLan);

    assert_eq!(
        send_request(&mut core, clock.now()),
        (FunctionCode::DelayMeasure, None)
    );
    clock.wall.set(None);
    clock.advance(Duration::from_millis(200));
    receive(&mut core, &delay_response(0, 100), clock.now());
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
    let mut core = core(null());
    let _rx = queue_time_sync(&mut core, TimeSyncProcedure::Lan);

    assert_eq!(
        send_request(&mut core, clock.now()),
        (FunctionCode::RecordCurrentTime, None)
    );
    clock.advance(Duration::from_millis(200));
    clock.wall.set(Some(SECOND_WALL_TIME));
    receive(&mut core, &empty_response(0), clock.now());
    assert_eq!(
        send_request(&mut core, clock.now()),
        (FunctionCode::Write, Some(FIRST_WALL_TIME))
    );
}

// catches a direct write that sends the system time instead of the clock's wall time
#[test]
fn direct_write_time_sync_writes_the_wall_time_of_the_clock() {
    let clock = TestClock::with_wall_time(Some(FIRST_WALL_TIME));
    let mut core = core(null());
    let _rx = queue_time_sync(&mut core, TimeSyncProcedure::DirectWriteAbsTime);

    assert_eq!(
        send_request(&mut core, clock.now()),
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
// application's callbacks rather than after them, and a scheduler that goes on to the retry in the
// same poll as the failure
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
    let mut core = core_with(app, config);
    let Ok(association) = core.associations().get_mut(OUTSTATION) else {
        panic!("no association");
    };
    association.on_need_time_observed();

    // each attempt that fails is a task boundary
    assert_eq!(poll(&mut core, clock.now()), Polled::Repoll);
    let after_callbacks = MonotonicTime::from_elapsed(Duration::from_secs(5));
    assert_eq!(
        poll(&mut core, clock.now()),
        Polled::Wait(Some(after_callbacks.saturating_add(retry)))
    );
    clock.advance(retry);
    assert_eq!(poll(&mut core, clock.now()), Polled::Repoll);
    let after_callbacks = MonotonicTime::from_elapsed(Duration::from_secs(11));
    assert_eq!(
        poll(&mut core, clock.now()),
        Polled::Wait(Some(after_callbacks.saturating_add(retry)))
    );
}

// catches a scheduler that goes on to the next request in the poll where a time sync failed to
// start: the second would fail in the same poll
#[test]
fn each_user_time_sync_that_fails_to_start_is_a_task_boundary() {
    // without a wall time, both fail to start
    let mut core = core(null());
    let mut first = queue_time_sync(&mut core, TimeSyncProcedure::Lan);
    let mut second = queue_time_sync(&mut core, TimeSyncProcedure::Lan);
    let not_started = Err(TaskErrorKind::SystemTimeNotAvailable.into());

    assert_eq!(poll(&mut core, START), Polled::Repoll);
    assert_eq!(first.try_recv(), Ok(not_started));
    assert_eq!(second.try_recv(), Err(TryRecvError::Empty));
    assert_eq!(poll(&mut core, START), Polled::Repoll);
    assert_eq!(second.try_recv(), Ok(not_started));
    assert_eq!(poll(&mut core, START), Polled::Wait(None));
}

/// Queue a read of `request`, returning the receiver of its outcome
fn queue_read<A: MasterApplication>(
    core: &mut MasterCore<A>,
    request: ReadRequest,
) -> oneshot::Receiver<Result<(), TaskError>> {
    let (promise, rx) = Promise::one_shot();
    queue(core, build_task::read(request, promise).into());
    rx
}

// catches a poll that fails a request it can't format and goes on to schedule in the same call
#[test]
fn a_request_that_cannot_be_formatted_ends_its_task_in_the_poll_that_starts_it() {
    let mut core = core(null());
    // g0v0 names no attribute, so the request can't be formatted
    let mut rx = queue_read(
        &mut core,
        ReadRequest::new().add_all_objects(Variation::Group0(0)),
    );

    assert_eq!(poll(&mut core, START), Polled::Repoll);
    let undefined = BadEncoding::UndefinedVariation(Variation::Group0(0));
    assert_eq!(rx.try_recv(), Ok(Err(undefined.into())));
    assert_eq!(poll(&mut core, START), Polled::Wait(None));
}

// catches a response timeout that ends the task without a task boundary, or counts from the time
// the request was staged rather than written
#[test]
fn an_expired_response_deadline_ends_its_task_with_a_repoll() {
    let mut core = core(null());
    let mut rx = queue_read(&mut core, ReadRequest::new().add_classes(Classes::class0()));
    let written = after(Duration::from_secs(1));
    let deadline = after(Duration::from_secs(1).saturating_add(Timeout::default().into()));

    assert_eq!(poll(&mut core, START), Polled::Transmit);
    send(&mut core, written);
    assert_eq!(
        poll(&mut core, written),
        Polled::Wait(Some(deadline.monotonic))
    );
    assert_eq!(poll(&mut core, deadline), Polled::Repoll);
    assert_eq!(
        rx.try_recv(),
        Ok(Err(TaskErrorKind::ResponseTimeout.into()))
    );
    assert_eq!(poll(&mut core, deadline), Polled::Wait(None));
}

// catches a task completed by its response that leaves the next poll to schedule at once, without
// a task boundary
#[test]
fn a_task_completed_by_its_response_ends_with_a_repoll() {
    let mut core = core(null());
    let mut rx = queue_read(&mut core, ReadRequest::new().add_classes(Classes::class0()));

    send(&mut core, START);
    receive(&mut core, &empty_response(0), START);
    assert_eq!(rx.try_recv(), Ok(Ok(())));
    assert_eq!(poll(&mut core, START), Polled::Repoll);
    assert_eq!(poll(&mut core, START), Polled::Wait(None));
}

// catches a command without acknowledgement completed by its write that leaves the next poll to
// schedule at once, without a task boundary
#[test]
fn a_command_completed_by_its_write_ends_with_a_repoll() {
    let mut core = core(null());
    let (promise, mut rx) = Promise::one_shot();
    let headers = CommandBuilder::single_header_u16(Group12Var1::from_op_type(OpType::LatchOn), 3);
    queue(
        &mut core,
        build_task::operate_no_ack(headers, promise).into(),
    );

    send(&mut core, START);
    assert_eq!(rx.try_recv(), Ok(Ok(())));
    assert_eq!(poll(&mut core, START), Polled::Repoll);
    assert_eq!(poll(&mut core, START), Polled::Wait(None));
}

// catches an idle wake, for input or a deadline, taken for a task boundary
#[test]
fn an_idle_wake_is_not_a_task_boundary() {
    let mut core = core(null());

    assert_eq!(poll(&mut core, START), Polled::Wait(None));
    assert_eq!(poll(&mut core, START), Polled::Wait(None));
    receive(&mut core, &null_unsolicited(0), START);
    assert_eq!(poll(&mut core, START), Polled::Wait(None));
}

/// An application whose first `begin_fragment` never returns, and that records whether the last
/// unsolicited response it was told of was a duplicate
struct StallsOnce {
    stall: bool,
    duplicate: Rc<Cell<Option<bool>>>,
}

impl ReadHandler for StallsOnce {
    async fn begin_fragment(&mut self, _read_type: ReadType, _header: ResponseHeader) {
        if std::mem::take(&mut self.stall) {
            std::future::pending::<()>().await;
        }
    }
}

impl MasterApplication for StallsOnce {
    type RequestReader = NoReader;
    type FileReader = NoReader;

    fn on_unsolicited_response(&mut self, is_duplicate: bool, _seq: Sequence) {
        self.duplicate.set(Some(is_duplicate));
    }
}

// catches an unsolicited response remembered before it's delivered: the outstation's retry would
// be taken for a duplicate and never delivered
#[test]
fn an_unsolicited_response_whose_delivery_is_dropped_is_delivered_again() {
    let duplicate = Rc::new(Cell::new(None));
    let mut core = core(StallsOnce {
        stall: true,
        duplicate: duplicate.clone(),
    });
    let fragment = null_unsolicited(0);
    {
        let fut = pin!(core.handle_input(from_outstation(&fragment), START));
        assert!(poll_once(fut).is_pending());
    }

    receive(&mut core, &fragment, START);
    assert_eq!(duplicate.get(), Some(false));
}

/// An application whose read callbacks take `delay` on the master's clock
struct SlowReads<'a> {
    clock: &'a TestClock,
    delay: Duration,
}

impl ReadHandler for SlowReads<'_> {
    async fn end_fragment(&mut self, _read_type: ReadType, _header: ResponseHeader) {
        self.clock.advance(self.delay);
    }
}

impl MasterApplication for SlowReads<'_> {
    type RequestReader = NoReader;
    type FileReader = NoReader;
}

// catches a periodic poll whose next run counts from the time its response arrived, before its
// read callbacks, rather than from after them
#[test]
fn a_periodic_poll_runs_again_one_period_after_its_read_callbacks() {
    let clock = TestClock::new();
    let app = SlowReads {
        clock: &clock,
        delay: Duration::from_secs(5),
    };
    let period = Duration::from_secs(10);
    let mut associations = AssociationMap::new();
    associations
        .register_with_polls(
            fragment_addr(OUTSTATION),
            AssociationConfig::quiet(),
            app,
            [(ReadRequest::new().add_classes(Classes::class0()), period)],
            START,
        )
        .unwrap();
    let mut core = MasterCore::new(BufferSize::min(), associations);

    assert_eq!(
        poll(&mut core, clock.now()),
        Polled::Wait(Some(after(period).monotonic))
    );
    clock.advance(period);
    send(&mut core, clock.now());
    receive(&mut core, &empty_response(0), clock.now());
    assert_eq!(poll(&mut core, clock.now()), Polled::Repoll);
    let after_callbacks = after(Duration::from_secs(15)).monotonic;
    assert_eq!(
        poll(&mut core, clock.now()),
        Polled::Wait(Some(after_callbacks.saturating_add(period)))
    );
}
