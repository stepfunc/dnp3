// Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
// No use to design, develop, specify, test, validate, or improve Other Implementations,
// subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
// Text and data mining rights, including for AI training, are reserved under
// Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

//! Checks that run the master core directly, without dnp3's Tokio I/O loop

use crate::driver::token::commit;
use crate::driver::Transmit;
use crate::link::parser::LinkIdentity;
use crate::link::LinkReadMode;
use crate::master::session::core_harness::link_status_request_from;
use crate::master::session::core_harness::stream_master;
use crate::master::AssociationErrorKind;
use crate::master::{StreamMasterSetup, UdpMasterSetup};
use alloc::rc::Rc;
use core::cell::Cell;
use core::future::Future;
use core::marker::PhantomData;
use core::mem::ManuallyDrop;
use core::num::{NonZeroU16, NonZeroUsize};
use core::pin::pin;
use core::task::Poll;
use core::time::Duration;

use std::sync::mpsc::{Receiver, TryRecvError};

use super::core::{Master, Session};
use super::core_harness::{link_status_from, read_input, response_frames, write_transmission};
use crate::app::control::{Group12Var1, OpType};
use crate::app::gen::count::CountVariation;
use crate::app::parse::options::ParseOptions;
use crate::app::parse::parser::ParsedFragment;
use crate::app::{
    BufferSize, FileStatus, FunctionCode, Group70Var4, Group70Var5, Period, ResponseHeader,
    RetryStrategy, Sequence, Timeout, Timestamp, Variation,
};
use crate::driver::token::{Output, ReadStep};
use crate::link::{test_data, EndpointAddress, LinkErrorMode};
use crate::master::association::AssociationConfig;
use crate::master::completion::Completions;
use crate::master::error::{
    BadEncoding, CommandError, PollErrorDetail, TaskErrorDetail, TimeSyncError,
};
use crate::master::poll::PollId;
use crate::master::request::{
    Classes, CommandBuilder, CommandHeaders, CommandMode, CommandSupport, ReadRequest,
    TimeSyncProcedure,
};
use crate::master::tasks::file::directory::DirectoryResult;
use crate::master::test_fixtures::{null, test_result, NullHandler, TestCompletions, TestSink};
use crate::master::tests::harness::requests::{
    delay_measure_response, empty_response, free_format_response, unsol_confirm, unsol_null,
};
use crate::master::{
    BlockNumber, FileAction, FileError, FileHandle, FileReadConfig, FileReader, MasterApplication,
    MasterConfig, NoReader, ReadHandler, ReadType, TaskError, TaskType,
};
use crate::phys::PhysAddr;
use crate::transport::sequence::Sequence as TransportSequence;
use crate::transport::writer::{Chunk, Transmission};
use crate::util::clock::{MonotonicTime, Now};
use crate::util::end::EndReason;
use crate::util::test_support::{
    feed, poll_once, Sent, WallClockBound, MASTER_REPLY, MASTER_REQUEST, OUTSTATION_REQUEST,
};

const OUTSTATION: EndpointAddress = EndpointAddress::raw(1024);
const HANDLE: u32 = 7;

/// The time the tests start at
const START: Now = Now::new(MonotonicTime::from_elapsed(Duration::ZERO), None);

/// The time `delay` after [`START`]
fn after(delay: Duration) -> Now {
    Now::new(START.monotonic.saturating_add(delay), None)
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
        Now::new(self.now.get(), self.wall.get())
    }
}

/// A UDP master with `config`, reading whole datagrams, built at `now` with no associations
fn udp_master<A: MasterApplication, S: Completions>(
    config: &MasterConfig,
    now: MonotonicTime,
) -> Master<A, S> {
    Master::udp(config, UdpMasterSetup::new(), LinkReadMode::Datagram, now)
}

/// The master's configuration: requests fit one frame
fn master_config() -> MasterConfig {
    MasterConfig::new(EndpointAddress::raw(1)).tx_buffer_size(BufferSize::min())
}

/// A core with one quiet association, whose application is `app`
fn core<A: MasterApplication>(app: A) -> Master<A, TestCompletions> {
    core_with(app, AssociationConfig::quiet())
}

/// A core with one association with `config`, whose application is `app`, added at [`START`], for
/// a session to begin then
fn core_with<A: MasterApplication, S: Completions>(
    app: A,
    config: AssociationConfig,
) -> Master<A, S> {
    core_configured(&master_config(), app, config)
}

/// A core with `master`'s configuration and one association with `config`, whose application is
/// `app`, added at [`START`], for a session to begin then
fn core_configured<A: MasterApplication, S: Completions>(
    master: &MasterConfig,
    app: A,
    config: AssociationConfig,
) -> Master<A, S> {
    let mut core = stream_master(master, START.monotonic);
    core.add_association(OUTSTATION, None, config, app, START.monotonic)
        .unwrap();
    core
}

/// What a poll returned, leaving any transmission staged
#[derive(Debug, PartialEq)]
enum Polled {
    Transmit,
    Wait(Option<MonotonicTime>),
    Repoll,
}

/// Poll the core at `now`, without writing what it stages
fn poll<A: MasterApplication, S: Completions>(session: &mut Session<'_, A, S>, now: Now) -> Polled {
    match session.poll(now) {
        Output::Transmit { .. } => Polled::Transmit,
        Output::Wait { deadline, .. } => Polled::Wait(deadline),
        Output::Repoll { .. } => Polled::Repoll,
    }
}

/// The OPEN response that grants the file
fn open_response(seq: u8) -> Vec<u8> {
    free_format_response(
        Sequence::new(seq),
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
    free_format_response(
        Sequence::new(seq),
        &Group70Var5 {
            file_handle: HANDLE,
            block_number: 0x8000_0000,
            file_data: b"abc",
        },
    )
}

/// Write the request the core staged at `now`, returning what it was
fn send<A: MasterApplication, S: Completions>(session: &mut Session<'_, A, S>, now: Now) -> Sent {
    match session.poll(now) {
        Output::Transmit { tx, .. } => write_transmission(tx, now).1,
        Output::Wait { .. } | Output::Repoll { .. } => panic!("nothing to transmit"),
    }
}

/// Feed the core's read arm `frames` at `now`, and handle the input they complete in one poll
fn receive_frames<A: MasterApplication, S: Completions>(
    session: &mut Session<'_, A, S>,
    frames: &[u8],
    now: Now,
) {
    let input = read_input(session, now, frames).expect("the frames held no input");
    let fut = pin!(input.handle(now));
    assert!(matches!(poll_once(fut), Poll::Ready(())));
}

/// Pass the outstation's fragment to the core at `now`, which handles it in one poll
fn receive<A: MasterApplication, S: Completions>(
    session: &mut Session<'_, A, S>,
    fragment: &[u8],
    now: Now,
) {
    let frames = response_frames(OUTSTATION, &mut TransportSequence::default(), fragment);
    receive_frames(session, &frames, now);
}

/// Neither `Send` nor `'static`, and holds `!Send` state across an await
struct LocalReader<'a> {
    blocks: Rc<Cell<usize>>,
    data: &'a mut Vec<u8>,
}

impl ReadHandler for LocalReader<'_> {
    async fn begin_fragment(&mut self, _read_type: ReadType, _header: ResponseHeader) {
        let blocks = self.blocks.clone();
        core::future::ready(()).await;
        drop(blocks);
    }
}

impl FileReader for LocalReader<'_> {
    fn opened(&mut self, _size: u32) -> FileAction {
        FileAction::Continue
    }

    async fn block_received(&mut self, _block_num: u32, data: &[u8]) -> FileAction {
        let blocks = self.blocks.clone();
        core::future::ready(()).await;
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
        core::future::ready(()).await;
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
    let _bound = WallClockBound::new();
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
        let mut master = core(app);
        let mut session = master.begin_session(None, START.monotonic);
        let config = FileReadConfig::default();
        session
            .read_file(
                OUTSTATION,
                "f.txt".to_string(),
                config,
                None,
                Box::new(reader),
            )
            .unwrap();

        send(&mut session, START);
        receive(&mut session, &open_response(0), START);
        send(&mut session, START);
        receive(&mut session, &last_block_response(1), START);
        // the unsolicited response reaches the application while the read waits for its CLOSE
        send(&mut session, START);
        receive(&mut session, &null_unsolicited(0), START);
    }
    assert_eq!(blocks.get(), 1);
    assert_eq!(data, b"abc");
    assert_eq!(fragments.get(), 1);
    assert_eq!(log, [ReadType::Unsolicited]);
}

/// A reader that holds a large value, so a task that holds it inline is large
struct LargeReader {
    _bytes: [u8; 256],
}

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
        core::future::ready(FileAction::Continue)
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

/// The most the future that handles input may take for an application whose callbacks are ready
/// at once, as the bindings' are: what it took before the application became a type parameter.
/// The readers' size doesn't count, so a large one can't make every input's future larger
const HANDLE_INPUT_FUTURE_BUDGET: usize = 2672;

#[test]
fn handle_input_future_fits_its_budget() {
    let _bound = WallClockBound::new();
    let mut master = core(LargeReaders);
    let mut session = master.begin_session(None, START.monotonic);
    let frames = response_frames(
        OUTSTATION,
        &mut TransportSequence::default(),
        &open_response(0),
    );
    let input = read_input(&mut session, START, &frames).unwrap();
    let fut = input.handle(START);
    let size = core::mem::size_of_val(&fut);
    assert!(size <= HANDLE_INPUT_FUTURE_BUDGET, "{size} bytes");
}

/// Wall times for a scripted clock, unlike the system time
const FIRST_WALL_TIME: Timestamp = Timestamp::new(1_000_000);
const SECOND_WALL_TIME: Timestamp = Timestamp::new(2_000_000);

/// Queue a time sync with `procedure`, returning the receiver of its outcome
fn queue_time_sync<A: MasterApplication>(
    session: &mut Session<'_, A, TestCompletions>,
    procedure: TimeSyncProcedure,
) -> Receiver<Result<(), TimeSyncError>> {
    let (promise, rx) = test_result();
    session
        .synchronize_time(OUTSTATION, procedure, promise)
        .unwrap();
    rx
}

/// Write the request the core staged at `now`, returning its function and the time it carries,
/// if it carries one
fn send_request<A: MasterApplication, S: Completions>(
    session: &mut Session<'_, A, S>,
    now: Now,
) -> (FunctionCode, Option<Timestamp>) {
    let Sent::Fragment(bytes) = send(session, now) else {
        panic!("not a fragment");
    };
    let request = ParsedFragment::parse(ParseOptions::default(), &bytes)
        .unwrap()
        .to_request()
        .unwrap();
    let header = request.objects.ok().and_then(|x| x.get_only_header().ok());
    let time = match header.as_ref().and_then(|x| x.count()) {
        Some(CountVariation::Group50Var1(seq)) => seq.single().map(|x| x.time),
        Some(CountVariation::Group50Var3(seq)) => seq.single().map(|x| x.time),
        _ => None,
    };
    (request.header.function, time)
}

// catches a time sync that reuses the wall time it read at the start, or gives the application a
// time that isn't the clock's
#[test]
fn non_lan_time_sync_writes_the_wall_time_read_after_the_delay_measurement() {
    let _bound = WallClockBound::new();
    let clock = TestClock::with_wall_time(Some(FIRST_WALL_TIME));
    let mut master = core(null());
    let mut session = master.begin_session(None, START.monotonic);
    let _rx = queue_time_sync(&mut session, TimeSyncProcedure::NonLan);

    assert_eq!(
        send_request(&mut session, clock.now()),
        (FunctionCode::DelayMeasure, None)
    );
    clock.wall.set(Some(SECOND_WALL_TIME));
    clock.advance(Duration::from_millis(200));
    receive(
        &mut session,
        &delay_measure_response(Sequence::new(0), 100),
        clock.now(),
    );
    // half of the 200 ms round trip less the outstation's 100 ms
    let expected = SECOND_WALL_TIME.checked_add(Duration::from_millis(50));
    assert_eq!(
        send_request(&mut session, clock.now()),
        (FunctionCode::Write, expected)
    );
}

// catches a time sync that keeps the wall time it read at the start instead of reading the clock
// again after the delay measurement
#[test]
fn non_lan_time_sync_fails_when_the_clock_has_no_wall_time_after_the_delay_measurement() {
    let _bound = WallClockBound::new();
    let clock = TestClock::with_wall_time(Some(FIRST_WALL_TIME));
    let mut master = core(null());
    let mut session = master.begin_session(None, START.monotonic);
    let rx = queue_time_sync(&mut session, TimeSyncProcedure::NonLan);

    assert_eq!(
        send_request(&mut session, clock.now()),
        (FunctionCode::DelayMeasure, None)
    );
    clock.wall.set(None);
    clock.advance(Duration::from_millis(200));
    receive(
        &mut session,
        &delay_measure_response(Sequence::new(0), 100),
        clock.now(),
    );
    assert_eq!(
        rx.try_recv().unwrap(),
        Err(TaskErrorDetail::SystemTimeNotAvailable.into())
    );
}

// catches a LAN time sync that records the system time instead of the clock's wall time, reads
// the clock again at the response, or corrects the recorded time for the time since
#[test]
fn lan_time_sync_records_the_wall_time_of_the_clock() {
    let _bound = WallClockBound::new();
    let clock = TestClock::with_wall_time(Some(FIRST_WALL_TIME));
    let mut master = core(null());
    let mut session = master.begin_session(None, START.monotonic);
    let _rx = queue_time_sync(&mut session, TimeSyncProcedure::Lan);

    assert_eq!(
        send_request(&mut session, clock.now()),
        (FunctionCode::RecordCurrentTime, None)
    );
    clock.advance(Duration::from_millis(200));
    clock.wall.set(Some(SECOND_WALL_TIME));
    receive(&mut session, &empty_response(Sequence::new(0)), clock.now());
    assert_eq!(
        send_request(&mut session, clock.now()),
        (FunctionCode::Write, Some(FIRST_WALL_TIME))
    );
}

// catches a direct write that sends the system time instead of the clock's wall time
#[test]
fn direct_write_time_sync_writes_the_wall_time_of_the_clock() {
    let _bound = WallClockBound::new();
    let clock = TestClock::with_wall_time(Some(FIRST_WALL_TIME));
    let mut master = core(null());
    let mut session = master.begin_session(None, START.monotonic);
    let _rx = queue_time_sync(&mut session, TimeSyncProcedure::DirectWriteAbsTime);

    assert_eq!(
        send_request(&mut session, clock.now()),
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
    let _bound = WallClockBound::new();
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
    let mut master: Master<_, TestCompletions> = core_with(app, config);
    let mut session = master.begin_session(None, START.monotonic);
    let Ok(association) = session.associations().get_mut(OUTSTATION) else {
        panic!("no association");
    };
    association.on_need_time_observed();

    // each attempt that fails is a task boundary
    assert_eq!(poll(&mut session, clock.now()), Polled::Repoll);
    let after_callbacks = MonotonicTime::from_elapsed(Duration::from_secs(5));
    assert_eq!(
        poll(&mut session, clock.now()),
        Polled::Wait(Some(after_callbacks.saturating_add(retry)))
    );
    clock.advance(retry);
    assert_eq!(poll(&mut session, clock.now()), Polled::Repoll);
    let after_callbacks = MonotonicTime::from_elapsed(Duration::from_secs(11));
    assert_eq!(
        poll(&mut session, clock.now()),
        Polled::Wait(Some(after_callbacks.saturating_add(retry)))
    );
}

// catches a scheduler that goes on to the next request in the poll where a time sync failed to
// start: the second would fail in the same poll
#[test]
fn each_user_time_sync_that_fails_to_start_is_a_task_boundary() {
    let _bound = WallClockBound::new();
    // without a wall time, both fail to start
    let mut master = core(null());
    let mut session = master.begin_session(None, START.monotonic);
    let first = queue_time_sync(&mut session, TimeSyncProcedure::Lan);
    let second = queue_time_sync(&mut session, TimeSyncProcedure::Lan);
    let not_started = Err(TaskErrorDetail::SystemTimeNotAvailable.into());

    assert_eq!(poll(&mut session, START), Polled::Repoll);
    assert_eq!(poll(&mut session, START), Polled::Repoll);
    // each requester is told at the entry after its failure
    assert_eq!(first.try_recv(), Ok(not_started));
    assert_eq!(second.try_recv(), Err(TryRecvError::Empty));
    assert_eq!(poll(&mut session, START), Polled::Wait(None));
    assert_eq!(second.try_recv(), Ok(not_started));
}

// catches a removal that drops the requester of a time sync whose failure to start is left for
// the next entry, which no longer finds the association to tell it
#[test]
fn removing_an_association_tells_the_requester_of_a_time_sync_that_failed_to_start() {
    let _bound = WallClockBound::new();
    // without a wall time, it fails to start
    let mut master = core(null());
    let mut session = master.begin_session(None, START.monotonic);
    let rx = queue_time_sync(&mut session, TimeSyncProcedure::Lan);

    assert_eq!(poll(&mut session, START), Polled::Repoll);
    session.remove_association(OUTSTATION);
    assert_eq!(poll(&mut session, START), Polled::Wait(None));
    assert_eq!(
        rx.try_recv(),
        Ok(Err(TaskErrorDetail::SystemTimeNotAvailable.into()))
    );
}

/// Queue a read of `request`, returning the receiver of its outcome
fn queue_read<A: MasterApplication>(
    session: &mut Session<'_, A, TestCompletions>,
    request: ReadRequest,
) -> Receiver<Result<(), TaskError>> {
    let (promise, rx) = test_result();
    session.read(OUTSTATION, request, promise).unwrap();
    rx
}

// catches a poll that fails a request it can't format and goes on to schedule in the same call
#[test]
fn a_request_that_cannot_be_formatted_ends_its_task_in_the_poll_that_starts_it() {
    let _bound = WallClockBound::new();
    let mut master = core(null());
    let mut session = master.begin_session(None, START.monotonic);
    // g0v0 names no attribute, so the request can't be formatted
    let rx = queue_read(
        &mut session,
        ReadRequest::new().add_all_objects(Variation::Group0(0)),
    );

    assert_eq!(poll(&mut session, START), Polled::Repoll);
    let undefined = BadEncoding::UndefinedVariation(Variation::Group0(0));
    assert_eq!(rx.try_recv(), Ok(Err(undefined.into())));
    assert_eq!(poll(&mut session, START), Polled::Wait(None));
}

// catches a response timeout that ends the task without a task boundary, or counts from the time
// the request was staged rather than written
#[test]
fn an_expired_response_deadline_ends_its_task_with_a_repoll() {
    let _bound = WallClockBound::new();
    let mut master = core(null());
    let mut session = master.begin_session(None, START.monotonic);
    let rx = queue_read(
        &mut session,
        ReadRequest::new().add_classes(Classes::class0()),
    );
    let written = after(Duration::from_secs(1));
    let deadline = after(Duration::from_secs(1).saturating_add(Timeout::default().into()));

    let Output::Transmit { tx, .. } = session.poll(START) else {
        panic!("nothing to transmit");
    };
    write_transmission(tx, written);
    assert_eq!(
        poll(&mut session, written),
        Polled::Wait(Some(deadline.monotonic))
    );
    assert_eq!(poll(&mut session, deadline), Polled::Repoll);
    assert_eq!(
        rx.try_recv(),
        Ok(Err(TaskErrorDetail::ResponseTimeout.into()))
    );
    assert_eq!(poll(&mut session, deadline), Polled::Wait(None));
}

// catches a task completed by its response that leaves the next poll to schedule at once, without
// a task boundary
#[test]
fn a_task_completed_by_its_response_ends_with_a_repoll() {
    let _bound = WallClockBound::new();
    let mut master = core(null());
    let mut session = master.begin_session(None, START.monotonic);
    let rx = queue_read(
        &mut session,
        ReadRequest::new().add_classes(Classes::class0()),
    );

    send(&mut session, START);
    receive(&mut session, &empty_response(Sequence::new(0)), START);
    assert_eq!(rx.try_recv(), Ok(Ok(())));
    assert_eq!(poll(&mut session, START), Polled::Repoll);
    assert_eq!(poll(&mut session, START), Polled::Wait(None));
}

// catches a command without acknowledgement completed by its write that leaves the next poll to
// schedule at once, without a task boundary
#[test]
fn a_command_completed_by_its_write_ends_with_a_repoll() {
    let _bound = WallClockBound::new();
    let mut master = core(null());
    let mut session = master.begin_session(None, START.monotonic);
    let (promise, rx) = test_result();
    let headers = CommandBuilder::single_header_u16(Group12Var1::from_op_type(OpType::LatchOn), 3);
    session
        .operate_no_ack(OUTSTATION, headers, promise)
        .unwrap();

    send(&mut session, START);
    assert_eq!(rx.try_recv(), Ok(Ok(())));
    assert_eq!(poll(&mut session, START), Polled::Repoll);
    assert_eq!(poll(&mut session, START), Polled::Wait(None));
}

// catches an idle wake, for input or a deadline, taken for a task boundary
#[test]
fn an_idle_wake_is_not_a_task_boundary() {
    let _bound = WallClockBound::new();
    let mut master = core(null());
    let mut session = master.begin_session(None, START.monotonic);

    assert_eq!(poll(&mut session, START), Polled::Wait(None));
    assert_eq!(poll(&mut session, START), Polled::Wait(None));
    receive(&mut session, &null_unsolicited(0), START);
    assert_eq!(poll(&mut session, START), Polled::Wait(None));
}

/// An application whose first `begin_fragment` never returns, and that records whether the last
/// unsolicited response it was told of was a duplicate
struct StallsOnce {
    stall: bool,
    duplicate: Rc<Cell<Option<bool>>>,
}

impl ReadHandler for StallsOnce {
    async fn begin_fragment(&mut self, _read_type: ReadType, _header: ResponseHeader) {
        if core::mem::take(&mut self.stall) {
            core::future::pending::<()>().await;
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
// be taken for a duplicate and never delivered. Also catches a dropped delivery that keeps the task
// in progress, or leaves its end for the next poll to report as a task boundary
#[test]
fn a_dropped_unsolicited_delivery_drops_the_task_and_is_delivered_again() {
    let _bound = WallClockBound::new();
    let duplicate = Rc::new(Cell::new(None));
    let mut master = core(StallsOnce {
        stall: true,
        duplicate: duplicate.clone(),
    });
    let mut session = master.begin_session(None, START.monotonic);
    let rx = queue_read(
        &mut session,
        ReadRequest::new().add_classes(Classes::class0()),
    );
    send(&mut session, START);
    let fragment = null_unsolicited(0);
    {
        let frames = response_frames(OUTSTATION, &mut TransportSequence::default(), &fragment);
        let input = read_input(&mut session, START, &frames).unwrap();
        let fut = pin!(input.handle(START));
        assert!(poll_once(fut).is_pending());
    }

    assert_eq!(rx.try_recv(), Err(TryRecvError::Disconnected));
    assert_eq!(poll(&mut session, START), Polled::Wait(None));
    receive(&mut session, &fragment, START);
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

/// A core with one quiet association, whose application is `app`, and its `polls`, added at
/// [`START`]
fn core_with_polls<A: MasterApplication, P: IntoIterator<Item = (ReadRequest, Period)>>(
    app: A,
    polls: P,
) -> Master<A, TestCompletions> {
    let mut core = core(app);
    for (request, period) in polls {
        core.add_poll(OUTSTATION, request, period, START.monotonic)
            .unwrap();
    }
    core
}

/// A class 0 read every `period`
fn class0_poll(period: Duration) -> (ReadRequest, Period) {
    (
        ReadRequest::new().add_classes(Classes::class0()),
        Period::saturating(period),
    )
}

/// Run a ten-second class 0 poll whose read callbacks take five seconds, answering it with
/// `response`, and return what the master waits for once the poll has ended
fn after_a_poll_with_slow_reads(response: &[u8]) -> Polled {
    let clock = TestClock::new();
    let app = SlowReads {
        clock: &clock,
        delay: Duration::from_secs(5),
    };
    let period = Duration::from_secs(10);
    let mut master = core_with_polls(app, [class0_poll(period)]);
    let mut session = master.begin_session(None, START.monotonic);

    assert_eq!(
        poll(&mut session, clock.now()),
        Polled::Wait(Some(after(period).monotonic))
    );
    clock.advance(period);
    send(&mut session, clock.now());
    receive(&mut session, response, clock.now());
    assert_eq!(poll(&mut session, clock.now()), Polled::Repoll);
    poll(&mut session, clock.now())
}

// catches a periodic poll whose next run counts from the time its response arrived, before its
// read callbacks, rather than from after them
#[test]
fn a_periodic_poll_runs_again_one_period_after_its_read_callbacks() {
    let _bound = WallClockBound::new();
    assert_eq!(
        after_a_poll_with_slow_reads(&empty_response(Sequence::new(0))),
        Polled::Wait(Some(after(Duration::from_secs(25)).monotonic))
    );
}

// catches a periodic poll that fails on the IIN2 bits of its response, after its read callbacks,
// whose next run counts from before them
#[test]
fn a_periodic_poll_rejected_by_iin2_runs_again_one_period_after_its_read_callbacks() {
    let _bound = WallClockBound::new();
    // IIN2.1, object unknown, and no objects
    assert_eq!(
        after_a_poll_with_slow_reads(&[0xC0, 0x81, 0x00, 0x02]),
        Polled::Wait(Some(after(Duration::from_secs(25)).monotonic))
    );
}

/// An application whose `on_task_success` takes `delay` on the master's clock
struct SlowSuccess<'a> {
    clock: &'a TestClock,
    delay: Duration,
}

impl ReadHandler for SlowSuccess<'_> {}

impl MasterApplication for SlowSuccess<'_> {
    type RequestReader = NoReader;
    type FileReader = NoReader;

    fn on_task_success(&mut self, _task_type: TaskType, _fc: FunctionCode, _seq: Sequence) {
        self.clock.advance(self.delay);
    }
}

// catches a periodic poll whose response it confirms, and whose next run counts from after the
// callback that reports its success rather than from the confirm's write
#[test]
fn a_confirmed_periodic_poll_runs_again_one_period_after_its_confirm() {
    let _bound = WallClockBound::new();
    let clock = TestClock::new();
    let app = SlowSuccess {
        clock: &clock,
        delay: Duration::from_secs(5),
    };
    let period = Duration::from_secs(10);
    let mut master = core_with_polls(app, [class0_poll(period)]);
    let mut session = master.begin_session(None, START.monotonic);

    clock.advance(period);
    send(&mut session, clock.now());
    // FIR, FIN and CON
    receive(&mut session, &[0xE0, 0x81, 0x00, 0x00], clock.now());
    let confirmed = clock.now();
    send(&mut session, confirmed);
    assert_eq!(poll(&mut session, clock.now()), Polled::Repoll);
    assert_eq!(
        poll(&mut session, clock.now()),
        Polled::Wait(Some(confirmed.monotonic.saturating_add(period)))
    );
}

/// A read with more object headers than the smallest transmit buffer holds
fn too_large_to_format() -> ReadRequest {
    (0..100).fold(ReadRequest::new(), |request, _| {
        request.add_all_objects(Variation::Group30Var1)
    })
}

/// The start or failure of a task, as the application is told
#[derive(Debug, PartialEq)]
enum TaskEvent {
    Start(TaskType, FunctionCode, Sequence),
    Fail(TaskType, TaskError),
}

/// An application that records the starts and failures of its tasks
struct TaskEvents<'a> {
    events: &'a Cell<Vec<TaskEvent>>,
}

impl TaskEvents<'_> {
    fn push(&self, event: TaskEvent) {
        let mut events = self.events.take();
        events.push(event);
        self.events.set(events);
    }
}

impl ReadHandler for TaskEvents<'_> {}

impl MasterApplication for TaskEvents<'_> {
    type RequestReader = NoReader;
    type FileReader = NoReader;

    fn on_task_start(&mut self, task_type: TaskType, function: FunctionCode, seq: Sequence) {
        self.push(TaskEvent::Start(task_type, function, seq));
    }

    fn on_task_fail(&mut self, task_type: TaskType, error: TaskError) {
        self.push(TaskEvent::Fail(task_type, error));
    }
}

// catches a poll whose request can't be formatted that runs again, after a period or on demand:
// it would fail each time, and one that fails without telling the application that the task it
// started ended
#[test]
fn a_periodic_poll_that_cannot_be_formatted_never_runs_again() {
    let _bound = WallClockBound::new();
    let failed = after(Duration::from_secs(1));
    let period = Duration::from_secs(10);
    let events = Cell::new(Vec::new());
    let mut master = core(TaskEvents { events: &events });
    let mut session = master.begin_session(None, START.monotonic);
    let unformattable = session
        .add_poll(
            OUTSTATION,
            too_large_to_format(),
            Period::saturating(Duration::from_secs(1)),
            START.monotonic,
        )
        .unwrap();
    let (request, other_period) = class0_poll(period);
    session
        .add_poll(OUTSTATION, request, other_period, START.monotonic)
        .unwrap();

    assert_eq!(poll(&mut session, failed), Polled::Repoll);
    assert_eq!(
        events.take(),
        [
            TaskEvent::Start(TaskType::PeriodicPoll, FunctionCode::Read, Sequence::new(0)),
            TaskEvent::Fail(TaskType::PeriodicPoll, TaskErrorDetail::WriteError.into()),
        ]
    );
    session
        .demand_poll(unformattable, failed.monotonic)
        .unwrap();
    assert_eq!(
        poll(&mut session, failed),
        Polled::Wait(Some(after(period).monotonic))
    );
    // the other poll still runs, with the sequence after the one the failed poll took
    send(&mut session, after(period));
    receive(
        &mut session,
        &empty_response(Sequence::new(1)),
        after(period),
    );
    assert_eq!(poll(&mut session, after(period)), Polled::Repoll);
    assert_eq!(
        poll(&mut session, after(period)),
        Polled::Wait(Some(after(Duration::from_secs(20)).monotonic))
    );
}

// catches a scheduler that leaves an association whose time sync failed to start at the front of
// the line: two whose time syncs keep failing, each due again by the time the other's failure is
// reported, would take every turn
#[test]
fn associations_whose_time_syncs_fail_to_start_take_turns_with_the_others() {
    let _bound = WallClockBound::new();
    // without a wall time, the time syncs fail to start
    let clock = TestClock::new();
    let app = || SlowFailures {
        clock: &clock,
        delay: Duration::from_secs(5),
    };
    let retry = Duration::from_secs(1);
    let time_sync = AssociationConfig::quiet()
        .auto_time_sync(Some(TimeSyncProcedure::Lan))
        .auto_tasks_retry_strategy(RetryStrategy::new(retry, retry));
    let mut master: Master<_, TestCompletions> = stream_master(&master_config(), START.monotonic);
    let mut session = master.begin_session(None, START.monotonic);
    for address in [1, 2] {
        let address = EndpointAddress::raw(address);
        session
            .add_association(address, None, time_sync, app(), START.monotonic)
            .unwrap();
        session
            .associations()
            .get_mut(address)
            .ok()
            .unwrap()
            .on_need_time_observed();
    }
    let polled = EndpointAddress::raw(3);
    session
        .add_association(
            polled,
            None,
            AssociationConfig::quiet(),
            app(),
            START.monotonic,
        )
        .unwrap();
    let (request, period) = class0_poll(retry);
    session
        .add_poll(polled, request, period, START.monotonic)
        .unwrap();

    assert_eq!(poll(&mut session, clock.now()), Polled::Repoll);
    assert_eq!(poll(&mut session, clock.now()), Polled::Repoll);
    // the third association's poll, due since the first second
    assert_eq!(poll(&mut session, clock.now()), Polled::Transmit);
}

/// An application whose clock takes `delay` on the master's clock to report that it has no time
struct SlowWithoutTime<'a> {
    clock: &'a TestClock,
    delay: Duration,
}

impl ReadHandler for SlowWithoutTime<'_> {}

impl MasterApplication for SlowWithoutTime<'_> {
    type RequestReader = NoReader;
    type FileReader = NoReader;

    fn current_time(&self, clock_time: Option<Timestamp>) -> Option<Timestamp> {
        if clock_time.is_none() {
            self.clock.advance(self.delay);
        }
        clock_time
    }
}

// catches an automatic non-LAN time sync that fails on its delay measurement, when the
// application's clock is slow to report it has no time, and arms its retry from before that
#[test]
fn an_automatic_time_sync_that_fails_on_a_response_retries_from_after_the_callbacks() {
    let _bound = WallClockBound::new();
    let clock = TestClock::with_wall_time(Some(FIRST_WALL_TIME));
    let app = SlowWithoutTime {
        clock: &clock,
        delay: Duration::from_secs(5),
    };
    let retry = Duration::from_secs(1);
    let config = AssociationConfig::quiet()
        .auto_time_sync(Some(TimeSyncProcedure::NonLan))
        .auto_tasks_retry_strategy(RetryStrategy::new(retry, retry));
    let mut master: Master<_, TestCompletions> = core_with(app, config);
    let mut session = master.begin_session(None, START.monotonic);
    let Ok(association) = session.associations().get_mut(OUTSTATION) else {
        panic!("no association");
    };
    association.on_need_time_observed();

    assert_eq!(
        send_request(&mut session, clock.now()),
        (FunctionCode::DelayMeasure, None)
    );
    clock.wall.set(None);
    receive(
        &mut session,
        &delay_measure_response(Sequence::new(0), 0),
        clock.now(),
    );
    assert_eq!(poll(&mut session, clock.now()), Polled::Repoll);
    let after_callbacks = MonotonicTime::from_elapsed(Duration::from_secs(5));
    assert_eq!(
        poll(&mut session, clock.now()),
        Polled::Wait(Some(after_callbacks.saturating_add(retry)))
    );
}

/// What happened, in order: the application's task and read callbacks, and the requesters being
/// told how their requests ended
#[derive(Copy, Clone, Debug, PartialEq)]
enum Event {
    Start(TaskType),
    /// the end of a read's fragment
    Fragment,
    Success(TaskType),
    Fail(TaskType),
    /// the requester with this name was told whether its request succeeded
    Completed(&'static str, bool),
    /// the requester with this name was told its request failed with this error
    Failed(&'static str, TaskErrorDetail),
    /// the file reader or directory requester with this name was told its read failed with this
    /// error
    Aborted(&'static str, FileError),
}

/// The events of a core and its requesters, shared between them
#[derive(Clone, Default)]
struct Log(Rc<Cell<Vec<Event>>>);

impl Log {
    fn push(&self, event: Event) {
        let mut events = self.0.take();
        events.push(event);
        self.0.set(events);
    }

    /// The events since the last take
    fn take(&self) -> Vec<Event> {
        self.0.take()
    }

    /// A sink that records whether the request of the requester with `name` succeeded
    fn sink<T: 'static, E: 'static>(&self, name: &'static str) -> TestSink<Result<T, E>> {
        let log = self.clone();
        TestSink::new(move |result: Result<T, E>| log.push(Event::Completed(name, result.is_ok())))
    }

    /// A sink that records whether the request of the requester with `name` succeeded, or the
    /// error it failed with
    fn task_sink<T: 'static>(&self, name: &'static str) -> TestSink<Result<T, TaskError>> {
        let log = self.clone();
        TestSink::new(move |result: Result<T, TaskError>| {
            log.push(match result {
                Ok(_) => Event::Completed(name, true),
                Err(err) => Event::Failed(name, err.0),
            })
        })
    }

    /// A file reader that records how the read of the reader with `name` ended
    fn reader(&self, name: &'static str) -> Box<LoggedReader> {
        Box::new(LoggedReader(self.clone(), name))
    }

    /// A sink that records how the directory read of the requester with `name` ended
    fn directory_sink(&self, name: &'static str) -> TestSink<DirectoryResult> {
        let log = self.clone();
        TestSink::new(move |result: DirectoryResult| {
            log.push(match result {
                Ok(_) => Event::Completed(name, true),
                Err(err) => Event::Aborted(name, err),
            })
        })
    }
}

/// A file reader that records how its read ended
struct LoggedReader(Log, &'static str);

impl FileReader for LoggedReader {
    fn opened(&mut self, _size: u32) -> FileAction {
        FileAction::Continue
    }

    async fn block_received(&mut self, _block_num: u32, _data: &[u8]) -> FileAction {
        FileAction::Continue
    }

    fn aborted(&mut self, err: FileError) {
        self.0.push(Event::Aborted(self.1, err));
    }

    fn completed(&mut self) {
        self.0.push(Event::Completed(self.1, true));
    }
}

/// An application that records its task callbacks and the end of each read fragment, with file
/// readers of type `F`
struct Logged<F = NoReader>(Log, PhantomData<F>);

impl<F> ReadHandler for Logged<F> {
    async fn end_fragment(&mut self, _read_type: ReadType, _header: ResponseHeader) {
        self.0.push(Event::Fragment);
    }
}

impl<F: FileReader> MasterApplication for Logged<F> {
    type RequestReader = NoReader;
    type FileReader = F;

    fn on_task_start(&mut self, task_type: TaskType, _fc: FunctionCode, _seq: Sequence) {
        self.0.push(Event::Start(task_type));
    }

    fn on_task_success(&mut self, task_type: TaskType, _fc: FunctionCode, _seq: Sequence) {
        self.0.push(Event::Success(task_type));
    }

    fn on_task_fail(&mut self, task_type: TaskType, _error: TaskError) {
        self.0.push(Event::Fail(task_type));
    }
}

/// A core with one association with `config`, whose application and requesters record to `log`
fn logged_core(log: &Log, config: AssociationConfig) -> Master<Logged, TestCompletions> {
    core_with(Logged(log.clone(), PhantomData), config)
}

/// Queue a class 0 read whose requester is `name`
fn queue_logged_read(
    session: &mut Session<'_, Logged, TestCompletions>,
    log: &Log,
    name: &'static str,
) {
    session.read(OUTSTATION, class0(), log.sink(name)).unwrap();
}

// catches a read whose requester is told before the read's callbacks run, before the confirm its
// last fragment asks for is written, or after its success is reported
#[test]
fn a_read_completes_once_its_confirm_is_written_and_before_its_success_is_reported() {
    let _bound = WallClockBound::new();
    let log = Log::default();
    let mut master = logged_core(&log, AssociationConfig::quiet());
    let mut session = master.begin_session(None, START.monotonic);
    queue_logged_read(&mut session, &log, "read");

    send(&mut session, START);
    // FIR, FIN and CON
    receive(&mut session, &[0xE0, 0x81, 0x00, 0x00], START);
    assert_eq!(
        log.take(),
        [Event::Start(TaskType::UserRead), Event::Fragment]
    );
    let Output::Transmit { tx: confirm, .. } = session.poll(START) else {
        panic!("no confirm to transmit");
    };
    // offered, but not yet written
    assert_eq!(log.take(), []);
    write_transmission(confirm, START);
    assert_eq!(
        log.take(),
        [
            Event::Completed("read", true),
            Event::Success(TaskType::UserRead)
        ]
    );
}

// catches a read whose requester is told of its failure after the application, or not at all
#[test]
fn a_read_that_times_out_completes_before_its_failure_is_reported() {
    let _bound = WallClockBound::new();
    let log = Log::default();
    let mut master = logged_core(&log, AssociationConfig::quiet());
    let mut session = master.begin_session(None, START.monotonic);
    queue_logged_read(&mut session, &log, "read");

    send(&mut session, START);
    let deadline = after(Timeout::default().into());
    assert_eq!(poll(&mut session, deadline), Polled::Repoll);
    assert_eq!(
        log.take(),
        [
            Event::Start(TaskType::UserRead),
            Event::Completed("read", false),
            Event::Fail(TaskType::UserRead)
        ]
    );
}

// catches a task answered by one response whose requester is told after its success is reported
#[test]
fn a_restart_completes_before_its_success_is_reported() {
    let _bound = WallClockBound::new();
    let log = Log::default();
    let mut master = logged_core(&log, AssociationConfig::quiet());
    let mut session = master.begin_session(None, START.monotonic);
    session
        .cold_restart(OUTSTATION, log.sink("restart"))
        .unwrap();

    send(&mut session, START);
    receive(
        &mut session,
        &delay_measure_response(Sequence::new(0), 100),
        START,
    );
    assert_eq!(
        log.take(),
        [
            Event::Start(TaskType::Restart),
            Event::Completed("restart", true),
            Event::Success(TaskType::Restart)
        ]
    );
}

// catches a task answered by one response whose requester is told of its failure after the
// application, or not at all
#[test]
fn a_restart_that_times_out_completes_before_its_failure_is_reported() {
    let _bound = WallClockBound::new();
    let log = Log::default();
    let mut master = logged_core(&log, AssociationConfig::quiet());
    let mut session = master.begin_session(None, START.monotonic);
    session
        .cold_restart(OUTSTATION, log.sink("restart"))
        .unwrap();

    send(&mut session, START);
    let deadline = after(Timeout::default().into());
    assert_eq!(poll(&mut session, deadline), Polled::Repoll);
    assert_eq!(
        log.take(),
        [
            Event::Start(TaskType::Restart),
            Event::Completed("restart", false),
            Event::Fail(TaskType::Restart)
        ]
    );
}

// catches a time sync whose requester is told after its success is reported
#[test]
fn a_user_time_sync_completes_before_its_success_is_reported() {
    let _bound = WallClockBound::new();
    let log = Log::default();
    let mut master = logged_core(&log, AssociationConfig::quiet());
    let mut session = master.begin_session(None, START.monotonic);
    let procedure = TimeSyncProcedure::DirectWriteAbsTime;
    session
        .synchronize_time(OUTSTATION, procedure, log.sink("time"))
        .unwrap();
    let now = Now {
        wall: Some(FIRST_WALL_TIME),
        ..START
    };

    send(&mut session, now);
    receive(&mut session, &empty_response(Sequence::new(0)), now);
    assert_eq!(
        log.take(),
        [
            Event::Start(TaskType::TimeSync),
            Event::Completed("time", true),
            Event::Success(TaskType::TimeSync)
        ]
    );
}

// catches a user's time sync that fails to start and tells its requester in the poll that
// started it, or reports it to the application as a task
#[test]
fn a_user_time_sync_that_fails_to_start_completes_at_the_next_entry_without_task_callbacks() {
    let _bound = WallClockBound::new();
    let log = Log::default();
    let mut master = logged_core(&log, AssociationConfig::quiet());
    let mut session = master.begin_session(None, START.monotonic);
    session
        .synchronize_time(OUTSTATION, TimeSyncProcedure::Lan, log.sink("time"))
        .unwrap();

    // without a wall time, it fails to start
    assert_eq!(poll(&mut session, START), Polled::Repoll);
    assert_eq!(log.take(), []);
    assert_eq!(poll(&mut session, START), Polled::Wait(None));
    assert_eq!(log.take(), [Event::Completed("time", false)]);
}

// catches a command without acknowledgement whose requester is told before it's written, or
// after its success is reported
#[test]
fn a_command_without_acknowledgement_completes_once_written_before_its_success_is_reported() {
    let _bound = WallClockBound::new();
    let log = Log::default();
    let mut master = logged_core(&log, AssociationConfig::quiet());
    let mut session = master.begin_session(None, START.monotonic);
    let headers = CommandBuilder::single_header_u16(Group12Var1::from_op_type(OpType::LatchOn), 3);
    session
        .operate_no_ack(OUTSTATION, headers, log.sink("command"))
        .unwrap();

    assert_eq!(poll(&mut session, START), Polled::Transmit);
    assert_eq!(log.take(), [Event::Start(TaskType::Command)]);
    send(&mut session, START);
    assert_eq!(
        log.take(),
        [
            Event::Completed("command", true),
            Event::Success(TaskType::Command)
        ]
    );
}

// catches a link status request reported to the application as a task, or whose requester is
// told before its answer arrives
#[test]
fn a_link_status_request_completes_on_its_answer_without_task_callbacks() {
    let _bound = WallClockBound::new();
    let log = Log::default();
    let mut master = logged_core(&log, AssociationConfig::quiet());
    let mut session = master.begin_session(None, START.monotonic);
    session
        .check_link_status(OUTSTATION, log.sink("link"))
        .unwrap();

    send(&mut session, START);
    assert_eq!(log.take(), []);
    receive_frames(&mut session, &link_status_from(OUTSTATION), START);
    assert_eq!(log.take(), [Event::Completed("link", true)]);
}

// catches a directory read that tells its requester only once the file is closed, or after its
// success is reported
#[test]
fn a_directory_read_completes_with_its_last_block_before_the_file_is_closed() {
    let _bound = WallClockBound::new();
    let log = Log::default();
    let mut master = logged_core(&log, AssociationConfig::quiet());
    let mut session = master.begin_session(None, START.monotonic);
    let config = FileReadConfig::default();
    let done = log.sink("directory");
    session
        .read_directory(OUTSTATION, "dir".to_string(), config, None, done)
        .unwrap();

    send(&mut session, START);
    receive(&mut session, &open_response(0), START);
    send(&mut session, START);
    receive(&mut session, &last_block_response(1), START);
    // the block isn't a valid listing: the requester is told so, while the transfer succeeds
    assert_eq!(
        log.take(),
        [
            Event::Start(TaskType::FileRead),
            Event::Completed("directory", false)
        ]
    );
    send(&mut session, START);
    receive(&mut session, &open_response(2), START);
    assert_eq!(log.take(), [Event::Success(TaskType::FileRead)]);
}

/// A class 0 read
fn class0() -> ReadRequest {
    ReadRequest::new().add_classes(Classes::class0())
}

// catches a request refused when it's queued that is reported to the application as a task, not
// reported to its requester at once, or refused for another reason than the first of: no such
// association, a full queue
#[test]
fn a_request_refused_when_queued_completes_at_once_without_task_callbacks() {
    let _bound = WallClockBound::new();
    let log = Log::default();
    let config = AssociationConfig::quiet().max_queued_user_requests(NonZeroUsize::MIN);
    let mut master = logged_core(&log, config);
    let mut session = master.begin_session(None, START.monotonic);
    let unknown = EndpointAddress::raw(2048);

    assert_eq!(
        session.read(OUTSTATION, class0(), log.task_sink("queued")),
        Ok(())
    );
    assert_eq!(log.take(), []);
    assert_eq!(
        session.read(OUTSTATION, class0(), log.task_sink("full")),
        Err(TaskErrorDetail::TooManyRequests.into())
    );
    assert_eq!(
        log.take(),
        [Event::Failed("full", TaskErrorDetail::TooManyRequests)]
    );
    assert_eq!(
        session.read(unknown, class0(), log.task_sink("unknown")),
        Err(TaskErrorDetail::NoSuchAssociation(unknown).into())
    );
    assert_eq!(
        log.take(),
        [Event::Failed(
            "unknown",
            TaskErrorDetail::NoSuchAssociation(unknown)
        )]
    );
}

// catches a file or directory read whose reader is built only once the read is queued: refused,
// the reader would be dropped untold, or told that the master shut down instead of why the read
// was refused
#[test]
fn a_file_read_refused_when_queued_tells_its_reader_once_why() {
    let _bound = WallClockBound::new();
    let log = Log::default();
    let app: Logged<LoggedReader> = Logged(log.clone(), PhantomData);
    let mut master: Master<_, TestCompletions> = core_with(app, AssociationConfig::quiet());
    let mut session = master.begin_session(None, START.monotonic);
    let unknown = EndpointAddress::raw(2048);
    let config = FileReadConfig::default();
    let dir_config = FileReadConfig::default();

    assert_eq!(
        session.read_file(unknown, "f".to_string(), config, None, log.reader("file")),
        Err(TaskErrorDetail::NoSuchAssociation(unknown).into())
    );
    let done = log.directory_sink("dir");
    assert_eq!(
        session.read_directory(unknown, "d".to_string(), dir_config, None, done),
        Err(TaskErrorDetail::NoSuchAssociation(unknown).into())
    );
    let err = FileError::from(TaskErrorDetail::NoSuchAssociation(unknown));
    assert_eq!(
        log.take(),
        [Event::Aborted("file", err), Event::Aborted("dir", err)]
    );
}

// catches a session end that leaves the task in progress or the queued requests unreported, fails
// them out of order or for another reason, reports the queued ones to the application as tasks,
// or doesn't carry the polls over to the next session: their deadlines, and a demand made while a
// user read ran
#[test]
fn ending_a_session_fails_its_requests_in_order_and_keeps_the_polls_for_the_next() {
    let _bound = WallClockBound::new();
    let log = Log::default();
    let mut master = logged_core(&log, AssociationConfig::quiet());
    let mut session = master.begin_session(None, START.monotonic);
    let (request, period) = class0_poll(Duration::from_secs(10));
    session
        .add_poll(OUTSTATION, request, period, START.monotonic)
        .unwrap();
    let (request, period) = class0_poll(Duration::from_secs(100));
    let demanded = session
        .add_poll(OUTSTATION, request, period, START.monotonic)
        .unwrap();
    for name in ["active", "first", "second"] {
        session
            .read(OUTSTATION, class0(), log.task_sink(name))
            .unwrap();
    }
    send(&mut session, START);
    assert_eq!(log.take(), [Event::Start(TaskType::UserRead)]);
    session.demand_poll(demanded, START.monotonic).unwrap();

    let master = session.end(EndReason::Disabled, after(Duration::from_secs(1)).monotonic);
    assert_eq!(
        log.take(),
        [
            Event::Failed("active", TaskErrorDetail::Disabled),
            Event::Fail(TaskType::UserRead),
            Event::Failed("first", TaskErrorDetail::Disabled),
            Event::Failed("second", TaskErrorDetail::Disabled),
        ]
    );

    let resumed = after(Duration::from_secs(3));
    let mut session = master.begin_session(None, resumed.monotonic);
    // the demanded poll runs at once
    send(&mut session, resumed);
    receive(&mut session, &empty_response(Sequence::new(1)), resumed);
    assert_eq!(poll(&mut session, resumed), Polled::Repoll);
    // the other poll is still due one period after it was added
    assert_eq!(
        poll(&mut session, resumed),
        Polled::Wait(Some(after(Duration::from_secs(10)).monotonic))
    );
}

// catches a session that starts the timers again when it begins: the keep-alive would wait a full
// period from the new session instead of keeping its deadline
#[test]
fn a_new_session_keeps_the_keep_alive_deadline() {
    let _bound = WallClockBound::new();
    let period = Period::saturating(Duration::from_secs(10));
    let config = AssociationConfig::quiet().keep_alive(Some(period));
    let mut master = core_with::<_, TestCompletions>(null(), config);
    let session = master.begin_session(None, START.monotonic);

    let master = session.end(EndReason::Disabled, after(Duration::from_secs(1)).monotonic);
    let resumed = after(Duration::from_secs(3));
    let mut session = master.begin_session(None, resumed.monotonic);
    assert_eq!(
        poll(&mut session, resumed),
        Polled::Wait(Some(after(Duration::from_secs(10)).monotonic))
    );
}

// catches a session end that leaves what the last task left for the next entry: the requester of a
// time sync that failed to start just before the connection was lost would be told only when the
// next session begins, which may be never
#[test]
fn ending_a_session_tells_the_requester_of_a_time_sync_that_failed_to_start() {
    let _bound = WallClockBound::new();
    let log = Log::default();
    let mut master = logged_core(&log, AssociationConfig::quiet());
    let mut session = master.begin_session(None, START.monotonic);
    // without a wall time, it fails to start, and its requester is told at the next entry
    session
        .synchronize_time(OUTSTATION, TimeSyncProcedure::Lan, log.sink("sync"))
        .unwrap();
    assert_eq!(poll(&mut session, START), Polled::Repoll);
    assert_eq!(log.take(), []);

    session.end(
        EndReason::Disconnected,
        after(Duration::from_secs(1)).monotonic,
    );
    assert_eq!(log.take(), [Event::Completed("sync", false)]);
}

/// A master with a quiet association whose application, requesters and file readers record to
/// `log`
fn logged_reader_core(log: &Log) -> Master<Logged<LoggedReader>, TestCompletions> {
    core_with(Logged(log.clone(), PhantomData), AssociationConfig::quiet())
}

// catches a dropped session that leaves its work for the next session, which would fail it for
// `NoConnection`, or reports it to no one: the requester of the task in progress would see its sink
// dropped, the application wouldn't hear that the task it started ended, or would hear twice, the
// queued requests would fail out of order, and a file read's reader would never be told how it
// ended, or would be told twice. With a read in progress, and with a file read in progress
#[test]
fn dropping_a_session_fails_its_work_as_shut_down() {
    let _bound = WallClockBound::new();
    let shutdown = TaskErrorDetail::Shutdown;
    let file_shutdown = FileError::from(shutdown);
    for file_first in [false, true] {
        let log = Log::default();
        let mut master = logged_reader_core(&log);
        {
            let mut session = master.begin_session(None, START.monotonic);
            let config = FileReadConfig::default();
            let reader = log.reader("file");
            if !file_first {
                session
                    .read(OUTSTATION, class0(), log.task_sink("read"))
                    .unwrap();
            }
            session
                .read_file(OUTSTATION, "f".to_string(), config, None, reader)
                .unwrap();
            session
                .read(OUTSTATION, class0(), log.task_sink("queued"))
                .unwrap();
            send(&mut session, START);
            log.take();
        }
        let expected = if file_first {
            vec![
                Event::Aborted("file", file_shutdown),
                Event::Fail(TaskType::FileRead),
                Event::Failed("queued", shutdown),
            ]
        } else {
            vec![
                Event::Failed("read", shutdown),
                Event::Fail(TaskType::UserRead),
                Event::Aborted("file", file_shutdown),
                Event::Failed("queued", shutdown),
            ]
        };
        assert_eq!(log.take(), expected, "file first: {file_first}");

        let mut session = master.begin_session(None, START.monotonic);
        assert_eq!(poll(&mut session, START), Polled::Wait(None));
        assert_eq!(log.take(), [], "file first: {file_first}");
    }
}

// catches an ending session that, dropped, leaves the queued requests for the next session, which
// would fail them for `NoConnection`, or drops them unreported
#[test]
fn dropping_an_ending_session_fails_the_queue_as_shut_down() {
    let _bound = WallClockBound::new();
    let log = Log::default();
    let mut master = logged_core(&log, AssociationConfig::quiet());
    let mut session = master.begin_session(None, START.monotonic);
    for name in ["active", "queued"] {
        session
            .read(OUTSTATION, class0(), log.task_sink(name))
            .unwrap();
    }
    send(&mut session, START);
    log.take();

    let ending = session.fail_active(EndReason::Disconnected, START.monotonic);
    assert_eq!(
        log.take(),
        [
            Event::Failed("active", TaskErrorDetail::NoConnection),
            Event::Fail(TaskType::UserRead),
        ]
    );
    drop(ending);
    assert_eq!(
        log.take(),
        [Event::Failed("queued", TaskErrorDetail::Shutdown)]
    );
}

// catches a dropped session that ends at a time other than the latest one a call passed the
// master: at the time it was last polled, the periodic poll whose read the drop ends would run again
// one period after that, instead of after the poll added later
#[test]
fn a_dropped_session_ends_at_the_latest_time_the_master_was_given() {
    let _bound = WallClockBound::new();
    let period = Duration::from_secs(10);
    let mut master = core_with_polls(null(), [class0_poll(period)]);
    let added = after(Duration::from_millis(10_500));
    {
        let mut session = master.begin_session(None, START.monotonic);
        send(&mut session, after(period));
        let (request, other_period) = class0_poll(Duration::from_secs(100));
        session
            .add_poll(OUTSTATION, request, other_period, added.monotonic)
            .unwrap();
    }

    let mut session = master.begin_session(None, added.monotonic);
    assert_eq!(
        poll(&mut session, added),
        Polled::Wait(Some(after(Duration::from_millis(20_500)).monotonic))
    );
}

// catches a refusal between sessions that tells a request to an association the master doesn't
// have, or no longer has, that there is no connection, as if it would be sent once there is one,
// or that refuses one to an association the master has as if it were gone
#[test]
fn between_sessions_a_request_is_refused_for_no_connection_unless_its_association_is_gone() {
    let _bound = WallClockBound::new();
    let mut master = core(null());
    let other = EndpointAddress::raw(2048);
    master
        .add_association(
            other,
            None,
            AssociationConfig::quiet(),
            null(),
            START.monotonic,
        )
        .unwrap();
    master.remove_association(other);
    let unknown = EndpointAddress::raw(4096);

    assert_eq!(
        master.refusal(OUTSTATION),
        TaskErrorDetail::NoConnection.into()
    );
    assert_eq!(
        master.refusal(other),
        TaskErrorDetail::NoSuchAssociation(other).into()
    );
    assert_eq!(
        master.refusal(unknown),
        TaskErrorDetail::NoSuchAssociation(unknown).into()
    );
}

/// Add a class 0 poll every ten seconds to the association with `address`
fn add_class0_poll<A: MasterApplication, S: Completions>(
    session: &mut Session<'_, A, S>,
    address: EndpointAddress,
) -> PollId {
    let (request, period) = class0_poll(Duration::from_secs(10));
    session
        .add_poll(address, request, period, START.monotonic)
        .unwrap()
}

// catches poll serials numbered per association: the stale id of a poll of the removed
// association would name the poll of the association added again with its address
#[test]
fn a_poll_of_a_removed_association_is_not_found_once_its_address_is_added_again() {
    let _bound = WallClockBound::new();
    let mut master = core(null());
    let mut session = master.begin_session(None, START.monotonic);
    let stale = add_class0_poll(&mut session, OUTSTATION);
    session.remove_association(OUTSTATION);
    session
        .add_association(
            OUTSTATION,
            None,
            AssociationConfig::quiet(),
            null(),
            START.monotonic,
        )
        .unwrap();
    let current = add_class0_poll(&mut session, OUTSTATION);

    assert_eq!(
        session.demand_poll(stale, START.monotonic),
        Err(PollErrorDetail::NoSuchPoll(stale).into())
    );
    assert_eq!(
        session.remove_poll(stale),
        Err(PollErrorDetail::NoSuchPoll(stale).into())
    );
    // the current poll was neither demanded nor removed
    assert_eq!(
        poll(&mut session, START),
        Polled::Wait(Some(after(Duration::from_secs(10)).monotonic))
    );
    assert_eq!(session.remove_poll(current), Ok(()));
}

// catches a poll found by its serial alone, or by serials numbered per association: the id of one
// association's poll, paired with another association, would demand a poll
#[test]
fn a_poll_id_paired_with_another_association_is_not_found() {
    let _bound = WallClockBound::new();
    let mut master = core(null());
    let mut session = master.begin_session(None, START.monotonic);
    let other = EndpointAddress::raw(2048);
    session
        .add_association(
            other,
            None,
            AssociationConfig::quiet(),
            null(),
            START.monotonic,
        )
        .unwrap();
    let id = add_class0_poll(&mut session, OUTSTATION);
    add_class0_poll(&mut session, other);
    let wrong = PollId::from_raw_parts(other, id.serial());

    assert_eq!(
        session.demand_poll(wrong, START.monotonic),
        Err(PollErrorDetail::NoSuchPoll(wrong).into())
    );
    assert_eq!(
        poll(&mut session, START),
        Polled::Wait(Some(after(Duration::from_secs(10)).monotonic))
    );
}

// catches a demand made between sessions that is lost, or a session start that restarts the
// timers of the polls, which would make the other poll wait a period from the session's start
// instead of from when it was added
#[test]
fn a_poll_demanded_between_sessions_runs_when_the_next_begins() {
    let _bound = WallClockBound::new();
    let mut master: Master<_, TestCompletions> = core(null());
    let (request, period) = class0_poll(Duration::from_secs(100));
    let id = master
        .add_poll(OUTSTATION, request, period, START.monotonic)
        .unwrap();
    master.demand_poll(id, START.monotonic).unwrap();
    let (request, period) = class0_poll(Duration::from_secs(10));
    master
        .add_poll(OUTSTATION, request, period, START.monotonic)
        .unwrap();

    let started = after(Duration::from_secs(5));
    let mut session = master.begin_session(None, started.monotonic);
    send(&mut session, started);
    receive(&mut session, &empty_response(Sequence::new(0)), started);
    assert_eq!(poll(&mut session, started), Polled::Repoll);
    // the other poll is due one period after it was added
    assert_eq!(
        poll(&mut session, started),
        Polled::Wait(Some(after(Duration::from_secs(10)).monotonic))
    );
}

/// The frame the core offers at `now`, left unwritten
fn staged<A: MasterApplication, S: Completions>(
    session: &mut Session<'_, A, S>,
    now: Now,
) -> Vec<u8> {
    let Output::Transmit { tx, .. } = session.poll(now) else {
        panic!("nothing to transmit");
    };
    tx.chunk().bytes.to_vec()
}

/// A read with two headers, which a poll shares rather than holding inline
fn two_headers() -> ReadRequest {
    ReadRequest::new()
        .add_all_objects(Variation::Group1Var2)
        .add_all_objects(Variation::Group30Var1)
}

// catches a staged poll run formatted again from its poll, which it would no longer find once the
// poll is removed: offered again, the run would send no request
#[test]
fn a_staged_poll_run_offered_again_after_its_poll_is_removed_sends_the_same_request() {
    let _bound = WallClockBound::new();
    let mut master = core(null());
    let mut session = master.begin_session(None, START.monotonic);
    let id = session
        .add_poll(
            OUTSTATION,
            two_headers(),
            Period::saturating(Duration::from_secs(10)),
            START.monotonic,
        )
        .unwrap();
    let due = after(Duration::from_secs(10));
    let first = staged(&mut session, due);

    session.remove_poll(id).unwrap();
    assert_eq!(staged(&mut session, due), first);
}

/// A command with 40 CROBs, whose 527-byte request takes three frames: 249 bytes in each of the
/// first two, and 29 in the last
fn forty_crobs() -> CommandHeaders {
    let mut builder = CommandBuilder::new();
    for index in 0..40 {
        builder.add_u16(Group12Var1::from_op_type(OpType::LatchOn), index);
    }
    builder.build()
}

/// The length of [`forty_crobs`]' request
const FORTY_CROBS: Option<usize> = Some(527);

/// A core with one quiet association, whose application is `app`, and a transmit buffer that
/// holds requests of several frames
fn multi_frame_core<A: MasterApplication>(app: A) -> Master<A, TestCompletions> {
    let master = MasterConfig::new(EndpointAddress::raw(1));
    core_configured(&master, app, AssociationConfig::quiet())
}

/// Queue a direct operate of [`forty_crobs`], returning the receiver of its outcome
fn queue_forty_crobs<A: MasterApplication>(
    session: &mut Session<'_, A, TestCompletions>,
) -> Receiver<Result<(), CommandError>> {
    let (promise, rx) = test_result();
    session
        .operate(
            OUTSTATION,
            CommandMode::DirectOperate,
            forty_crobs(),
            promise,
        )
        .unwrap();
    rx
}

/// A frame of `len` bytes formatted and not yet written, after which the fragment continues at
/// `next`, or ends
fn ready(len: u16, next: Option<usize>) -> Transmission {
    Transmission::Ready {
        len: NonZeroU16::new(len).unwrap(),
        next: next.and_then(NonZeroUsize::new),
    }
}

/// Write the frame the core offers at `now`, returning it, and whether the transmission goes on
fn write_frame<A: MasterApplication, S: Completions>(
    session: &mut Session<'_, A, S>,
    now: Now,
) -> (Vec<u8>, bool) {
    let Output::Transmit { tx, .. } = session.poll(now) else {
        panic!("nothing to transmit");
    };
    let frame = tx.chunk().bytes.to_vec();
    let more = commit(tx, now).is_some();
    (frame, more)
}

/// The transport header of a frame the master wrote
fn transport_header(frame: &[u8]) -> u8 {
    frame[10]
}

/// Each frame of the transmission `tx` offers at `now`, taken through [`Transmit::written`] alone,
/// as an I/O loop that follows its continuation does
fn written_frames<A: MasterApplication, S: Completions>(
    tx: Transmit<'_, Master<A, S>>,
    now: Now,
) -> Vec<Vec<u8>> {
    let mut frames = Vec::new();
    let mut next = Some(tx);
    while let Some(tx) = next {
        frames.push(tx.chunk().bytes.to_vec());
        next = tx.written(now);
    }
    frames
}

// catches a `Transmit::written` that ends the transmission after its first frame, or that hands
// out the same frame again, so an I/O loop following it would write part of a request
#[test]
fn written_hands_out_each_frame_of_a_request_and_nothing_after_the_last() {
    let _bound = WallClockBound::new();
    let mut master = multi_frame_core(null());
    let mut session = master.begin_session(None, START.monotonic);
    let _rx = queue_forty_crobs(&mut session);
    let Output::Transmit { tx, .. } = session.poll(START) else {
        panic!("expected the request");
    };
    let frames = written_frames(tx, START);
    let headers: Vec<u8> = frames.iter().map(|frame| transport_header(frame)).collect();
    // FIR with sequence 0, then 1, then FIN with sequence 2
    assert_eq!(headers, [0x40, 0x01, 0x82]);
    assert!(matches!(session.poll(START), Output::Wait { .. }));
}

// catches a `Transmit::written` that ends the transmission after a link-layer reply that goes
// ahead of it, so an I/O loop following it would never write the request
#[test]
fn written_hands_out_a_request_after_the_reply_that_goes_ahead_of_it() {
    let _bound = WallClockBound::new();
    let mut master = multi_frame_core(null());
    let mut session = master.begin_session(None, START.monotonic);
    // the outstation asks for the link status, and the reply waits, unwritten
    {
        let Output::Wait { read, .. } = session.poll(START) else {
            panic!("expected the read arm");
        };
        let ReadStep::Read {
            read: mut space, ..
        } = read.step()
        else {
            panic!("expected a read");
        };
        let request = link_status_request_from(OUTSTATION);
        let count = space
            .space()
            .iter_mut()
            .zip(&request)
            .map(|(dest, src)| *dest = *src)
            .count();
        let ReadStep::Reply { .. } = space.received(count, PhysAddr::NONE).step() else {
            panic!("expected the reply");
        };
    }
    let _rx = queue_forty_crobs(&mut session);
    let Output::Transmit { tx, .. } = session.poll(START) else {
        panic!("expected the reply");
    };
    let frames = written_frames(tx, START);
    // LINK_STATUS from the master, DIR set, then the request's three frames
    assert_eq!(frames.len(), 4);
    assert_eq!(frames[0][3], 0x8B);
    let headers: Vec<u8> = frames[1..]
        .iter()
        .map(|frame| transport_header(frame))
        .collect();
    assert_eq!(headers, [0x40, 0x01, 0x82]);
}

// catches a request formatted again from its task for each frame, which starts it over at its
// first frame, or formats it again whole for each, and one whose formatted request isn't kept
// while its frames go out
#[test]
fn a_request_is_formatted_once_and_its_frames_offered_from_the_formatted_request() {
    let _bound = WallClockBound::new();
    let mut master = multi_frame_core(null());
    let mut session = master.begin_session(None, START.monotonic);
    let _rx = queue_forty_crobs(&mut session);

    // the first poll formats the request and its first frame, which takes sequence 0
    let first = staged(&mut session, START);
    assert_eq!(
        session.formatting(),
        (Some((FORTY_CROBS, ready(292, Some(249)))), 1)
    );
    // offered again unwritten, it's the same frame, and nothing more is formatted
    assert_eq!(write_frame(&mut session, START), (first, true));
    assert_eq!(
        session.formatting(),
        (Some((FORTY_CROBS, Transmission::Next(249))), 1)
    );

    // a byte of the second frame's part of the formatted request changed in place, which only a
    // request formatted once keeps: the index of CROB 20
    let mut expected = session.tx_buffer().get(527).unwrap().to_vec();
    expected[267] = 0xAA;
    let mut cursor = session.tx_buffer().write_cursor();
    cursor.seek_to(267).unwrap();
    cursor.write_u8(0xAA).unwrap();

    let (second, more) = write_frame(&mut session, START);
    assert_eq!((transport_header(&second), more), (0x01, true));
    assert_eq!(test_data::user_data(&second).unwrap().1, expected[249..498]);
    assert_eq!(
        session.formatting(),
        (Some((FORTY_CROBS, Transmission::Next(498))), 2)
    );
    let (last, more) = write_frame(&mut session, START);
    assert_eq!((transport_header(&last), more), (0x82, false));
    assert_eq!(session.formatting(), (None, 3));
}

// catches a frame offered again that is formatted again, taking another sequence number, one
// dropped instead of offered again, and a response timer that starts before the last frame is
// written, or at the poll that offers it instead of when it's written
#[test]
fn a_dropped_middle_frame_is_offered_again_and_the_response_timer_starts_after_the_last_frame() {
    let _bound = WallClockBound::new();
    let mut master = multi_frame_core(null());
    let mut session = master.begin_session(None, START.monotonic);
    let _rx = queue_forty_crobs(&mut session);

    let (first, _) = write_frame(&mut session, START);
    let middle = staged(&mut session, after(Duration::from_secs(1)));
    // the response timeout passes while the middle frame waits
    let resumed = after(Duration::from_secs(10));
    assert_eq!(write_frame(&mut session, resumed), (middle.clone(), true));
    let Output::Transmit { tx, .. } = session.poll(after(Duration::from_secs(11))) else {
        panic!("nothing to transmit");
    };
    let last = tx.chunk().bytes.to_vec();
    let written = after(Duration::from_secs(12));
    assert!(commit(tx, written).is_none());

    // FIR with sequence 0, then 1, then FIN with 2
    assert_eq!(
        [first, middle, last].map(|frame| transport_header(&frame)),
        [0x40, 0x01, 0x82]
    );
    let deadline = written.monotonic.saturating_add(Timeout::default().into());
    assert_eq!(poll(&mut session, written), Polled::Wait(Some(deadline)));
}

// catches a command without acknowledgement completed by the write of its first frame, or by
// the poll that offers its last frame instead of that frame's write
#[test]
fn a_command_without_acknowledgement_completes_once_its_last_frame_is_written() {
    let _bound = WallClockBound::new();
    let mut master = multi_frame_core(null());
    let mut session = master.begin_session(None, START.monotonic);
    let (promise, rx) = test_result();
    session
        .operate_no_ack(OUTSTATION, forty_crobs(), promise)
        .unwrap();

    for _ in 0..2 {
        assert!(write_frame(&mut session, START).1);
        assert_eq!(rx.try_recv(), Err(TryRecvError::Empty));
    }
    let Output::Transmit { tx: last, .. } = session.poll(START) else {
        panic!("nothing to transmit");
    };
    assert_eq!(rx.try_recv(), Err(TryRecvError::Empty));
    assert!(commit(last, START).is_none());
    assert_eq!(rx.try_recv(), Ok(Ok(())));
    assert_eq!(poll(&mut session, START), Polled::Repoll);
}

// catches a collector whose frame budget is what the default transmit buffer holds, which would
// reject a valid request in more frames from a master with a larger buffer
#[test]
fn a_request_in_more_frames_than_the_default_buffer_holds_is_collected_whole() {
    let _bound = WallClockBound::new();
    let master =
        MasterConfig::new(EndpointAddress::raw(1)).tx_buffer_size(BufferSize::new(4096).unwrap());
    let mut master: Master<_, TestCompletions> =
        core_configured(&master, null(), AssociationConfig::quiet());
    let mut session = master.begin_session(None, START.monotonic);
    let block = vec![0x55; 3000];
    let (promise, _rx) = test_result();
    session
        .write_file_block(
            OUTSTATION,
            FileHandle::new(HANDLE),
            BlockNumber::default(),
            block.clone(),
            promise,
        )
        .unwrap();

    // FIR, FIN and sequence 0, WRITE, then one g70v5 of 3008 bytes: the handle, block 0 and the
    // data, in 13 frames
    let mut expected = vec![0xC0, 0x02, 70, 5, 0x5B, 0x01, 0xC0, 0x0B];
    expected.extend(HANDLE.to_le_bytes());
    expected.extend([0, 0, 0, 0]);
    expected.extend(block);
    assert_eq!(send(&mut session, START), Sent::Fragment(expected));
}

// catches a master that accepts an association it can't reach: on a stream, a socket address it
// can't send to, and on UDP, no address, so its requests would go nowhere
#[test]
fn an_association_whose_destination_does_not_fit_the_transport_is_refused() {
    let _bound = WallClockBound::new();
    let peer = udp_peers().0.socket_addr();
    let stream: Master<NullHandler, TestCompletions> =
        stream_master(&master_config(), START.monotonic);
    let udp: Master<NullHandler, TestCompletions> = udp_master(&master_config(), START.monotonic);
    for (mut core, wrong, fits) in [(stream, peer, None), (udp, None, peer)] {
        let result = core.add_association(
            OUTSTATION,
            wrong,
            AssociationConfig::quiet(),
            null(),
            START.monotonic,
        );
        assert_eq!(
            result.map_err(|err| err.kind()),
            Err(AssociationErrorKind::WrongDestination)
        );
        let result = core.add_association(
            OUTSTATION,
            fits,
            AssociationConfig::quiet(),
            null(),
            START.monotonic,
        );
        assert_eq!(result, Ok(()));
    }
}

// catches a check that follows the read mode instead of the transport: a UDP master that reads
// frames spanning datagrams still sends to each outstation's socket address, so an association
// without one is refused, and the refusal leaves its address free
#[test]
fn a_udp_master_reading_frames_across_datagrams_still_needs_a_socket_address() {
    let _bound = WallClockBound::new();
    let peer = udp_peers().0.socket_addr();
    let mut core: Master<NullHandler, TestCompletions> = Master::udp(
        &master_config(),
        UdpMasterSetup::new(),
        LinkReadMode::Stream,
        START.monotonic,
    );
    let result = core.add_association(
        OUTSTATION,
        None,
        AssociationConfig::quiet(),
        null(),
        START.monotonic,
    );
    assert_eq!(
        result.map_err(|err| err.kind()),
        Err(AssociationErrorKind::WrongDestination)
    );
    let result = core.add_association(
        OUTSTATION,
        peer,
        AssociationConfig::quiet(),
        null(),
        START.monotonic,
    );
    assert_eq!(result, Ok(()));
}

// catches a master built from a setup whose polls' timers don't start when it's built: the poll
// would run at once, or never
#[test]
fn the_polls_of_a_setup_start_their_timers_when_the_master_is_built() {
    let _bound = WallClockBound::new();
    let mut setup = StreamMasterSetup::new();
    setup
        .add_association(OUTSTATION, AssociationConfig::quiet(), null())
        .unwrap()
        .add_poll(class0(), Period::saturating(Duration::from_secs(10)));
    let built = after(Duration::from_secs(5));
    let mut master: Master<_, TestCompletions> = Master::stream(
        &master_config(),
        setup,
        LinkErrorMode::Close,
        built.monotonic,
    );
    let mut session = master.begin_session(None, built.monotonic);
    let Output::Wait { deadline, .. } = session.poll(built) else {
        panic!("expected the wait for the poll");
    };
    assert_eq!(
        deadline,
        Some(MonotonicTime::from_elapsed(Duration::from_secs(15)))
    );
}

// catches a session begun with the header that identified its connection that drops the header,
// so a link status request the outstation sent first would never be answered
#[test]
fn a_session_begun_with_an_identifying_header_answers_it() {
    let _bound = WallClockBound::new();
    let mut master: Master<NullHandler, TestCompletions> =
        stream_master(&master_config(), START.monotonic);
    let request = link_status_request_from(OUTSTATION);
    let header: [u8; 10] = request.as_slice().try_into().unwrap();
    let identity = LinkIdentity::from_header(&header).unwrap();
    let mut session = master.begin_session(Some(identity), START.monotonic);
    let Output::Wait { read, .. } = session.poll(START) else {
        panic!("expected the read arm");
    };
    let ReadStep::Reply { reply, .. } = read.step() else {
        panic!("expected the reply to the header");
    };
    let chunk = reply.chunk();
    // LINK_STATUS from the master, DIR set, to the outstation that sent the header
    assert_eq!(chunk.bytes[3], 0x8B);
    assert_eq!(chunk.bytes[4..6], OUTSTATION.raw_value().to_le_bytes());
}

// catches a session end that leaves a request partly written in place, so the next session would
// go on with its remaining frames, or a session start that keeps the transport sequence where the
// session before left it
#[test]
fn a_session_that_ends_mid_request_fails_it_and_the_next_session_starts_over() {
    let _bound = WallClockBound::new();
    let mut master = multi_frame_core(null());
    let mut session = master.begin_session(None, START.monotonic);
    let rx = queue_forty_crobs(&mut session);
    assert!(write_frame(&mut session, START).1);

    #[cfg(feature = "std")]
    let lost = EndReason::Io(std::io::ErrorKind::ConnectionReset.into());
    #[cfg(not(feature = "std"))]
    let lost = EndReason::Disconnected;
    let master = session.end(lost, START.monotonic);
    assert_eq!(rx.try_recv(), Ok(Err(TaskErrorDetail::from(lost).into())));
    assert_eq!(master.formatting().0, None);

    let resumed = after(Duration::from_secs(1));
    let mut session = master.begin_session(None, resumed.monotonic);
    let _rx = queue_forty_crobs(&mut session);
    let (first, _) = write_frame(&mut session, resumed);
    // FIR with sequence 0
    assert_eq!(transport_header(&first), 0x40);
    assert_eq!(
        session.formatting(),
        (Some((FORTY_CROBS, Transmission::Next(249))), 1)
    );
}

// catches a session start that keeps a request left partly written by a session that was
// forgotten rather than ended, so the new session would go on with its remaining frames
#[test]
fn a_session_started_after_one_forgotten_mid_request_drops_it_and_starts_over() {
    let _bound = WallClockBound::new();
    let mut master = multi_frame_core(null());
    let mut session = master.begin_session(None, START.monotonic);
    let _dropped = queue_forty_crobs(&mut session);
    assert!(write_frame(&mut session, START).1);
    // left undropped, as a leaked session is
    let _forgotten = ManuallyDrop::new(session);

    let resumed = after(Duration::from_secs(1));
    let mut session = master.begin_session(None, resumed.monotonic);
    assert_eq!(session.formatting(), (None, 0));

    let _rx = queue_forty_crobs(&mut session);
    let (first, _) = write_frame(&mut session, resumed);
    // FIR with sequence 0
    assert_eq!(transport_header(&first), 0x40);
    assert_eq!(
        session.formatting(),
        (Some((FORTY_CROBS, Transmission::Next(249))), 1)
    );
}

// catches a transmission kept by the removal of another association that starts over at its
// first frame: the outstation would get the request's first segment twice, with a new sequence
#[test]
fn removing_another_association_mid_request_keeps_its_frame_progress() {
    let _bound = WallClockBound::new();
    let mut master = multi_frame_core(null());
    let mut session = master.begin_session(None, START.monotonic);
    let other = EndpointAddress::raw(2048);
    session
        .add_association(
            other,
            None,
            AssociationConfig::quiet(),
            null(),
            START.monotonic,
        )
        .unwrap();
    let _rx = queue_forty_crobs(&mut session);
    assert!(write_frame(&mut session, START).1);

    assert!(session.remove_association(other).is_some());
    let (second, more) = write_frame(&mut session, START);
    // the second segment, sequence 1, neither FIR nor FIN
    assert_eq!((transport_header(&second), more), (0x01, true));
}

/// The bytes of a chunk and where they go
fn owned(chunk: Chunk<'_>) -> (Vec<u8>, PhysAddr) {
    (chunk.bytes.to_vec(), chunk.destination)
}

/// Feed the read arm of `core` at `now` the bytes of `frame`, read from `source`, and leave the
/// reply it needs unwritten, as a read arm a deadline or handle message interrupts does,
/// returning the reply and where it goes
fn hold_reply<A: MasterApplication, S: Completions>(
    session: &mut Session<'_, A, S>,
    now: Now,
    frame: &[u8],
    source: PhysAddr,
) -> (Vec<u8>, PhysAddr) {
    let Output::Wait { read, .. } = session.poll(now) else {
        panic!("nothing to read");
    };
    let ReadStep::Read {
        read: mut space, ..
    } = read.step()
    else {
        panic!("expected a read");
    };
    let count = space
        .space()
        .iter_mut()
        .zip(frame)
        .map(|(dest, src)| *dest = *src)
        .count();
    let ReadStep::Reply { reply, .. } = space.received(count, source).step() else {
        panic!("expected a reply");
    };
    owned(reply.chunk())
}

// catches a request scheduled while a link-layer reply waits that goes ahead of the reply, that
// formats its first frame behind the reply, taking a transport sequence number before the reply
// is written, that loses the reply, or the input the reply held up, and input taken by a handling
// future dropped before it's polled
#[test]
fn a_held_reply_goes_ahead_of_a_newly_scheduled_request_whose_first_frame_waits_for_it() {
    let _bound = WallClockBound::new();
    let mut master = core(null());
    let mut session = master.begin_session(None, START.monotonic);
    let reply = hold_reply(&mut session, START, &OUTSTATION_REQUEST, PhysAddr::NONE);
    assert_eq!(reply, (MASTER_REPLY.to_vec(), PhysAddr::NONE));
    let _rx = queue_read(&mut session, class0());

    let Output::Transmit { tx, .. } = session.poll(START) else {
        panic!("nothing to transmit");
    };
    assert_eq!(owned(tx.chunk()), reply);
    // the READ, with sequence 0, class 0, is formatted, and none of its frames
    assert_eq!(
        tx.core().formatting(),
        (Some((Some(5), Transmission::START)), 0)
    );
    assert!(commit(tx, START).is_some());
    assert_eq!(
        send(&mut session, START),
        Sent::Fragment(vec![0xC0, 0x01, 0x3C, 0x01, 0x06])
    );
    // the link status request the reply answered is input once the reply is written, and stays
    // input while a future that would handle it is dropped unpolled
    let Some(input) = read_input(&mut session, START, &[]) else {
        panic!("the link status request was lost");
    };
    drop(input.handle(START));
    let Some(input) = read_input(&mut session, START, &[]) else {
        panic!("the link status request was lost with an unpolled future");
    };
    assert!(matches!(
        poll_once(pin!(input.handle(START))),
        Poll::Ready(())
    ));
    assert!(read_input(&mut session, START, &[]).is_none());
    assert_eq!(
        poll(&mut session, START),
        Polled::Wait(Some(after(Timeout::default().into()).monotonic))
    );
}

// catches a reply that holds up a request the core can't format, so the failure reaches its
// requester, and the poll's end the I/O loop's handle messages, only once the reply is written
#[test]
fn a_request_that_cannot_be_formatted_fails_at_once_while_a_reply_waits() {
    let _bound = WallClockBound::new();
    let mut master = core(null());
    let mut session = master.begin_session(None, START.monotonic);
    let reply = hold_reply(&mut session, START, &OUTSTATION_REQUEST, PhysAddr::NONE);
    let rx = queue_read(
        &mut session,
        ReadRequest::new().add_all_objects(Variation::Group0(0)),
    );

    assert_eq!(poll(&mut session, START), Polled::Repoll);
    let undefined = BadEncoding::UndefinedVariation(Variation::Group0(0));
    assert_eq!(rx.try_recv(), Ok(Err(undefined.into())));
    // with nothing to transmit, the read arm offers the reply
    let Output::Wait { read, .. } = session.poll(START) else {
        panic!("expected the read arm");
    };
    let ReadStep::Reply { reply: token, .. } = read.step() else {
        panic!("the reply was lost");
    };
    assert_eq!(owned(token.chunk()), reply);
}

/// The UDP addresses of the association's outstation and of another peer
fn udp_peers() -> (PhysAddr, PhysAddr) {
    let addr = |port| PhysAddr::from(core::net::SocketAddr::from(([127, 0, 0, 1], port)));
    (addr(20000), addr(20001))
}

// catches a reply sent to where the request after it goes rather than to the peer it answers, on
// either path a reply goes out, and a request sent to the peer the reply went to
#[test]
fn a_udp_reply_goes_to_the_peer_it_answers_and_the_request_after_it_to_its_outstation() {
    let _bound = WallClockBound::new();
    let (outstation, other) = udp_peers();
    let mut master: Master<_, TestCompletions> = udp_master(&master_config(), START.monotonic);
    let mut session = master.begin_session(None, START.monotonic);
    session
        .add_association(
            OUTSTATION,
            outstation.socket_addr(),
            AssociationConfig::quiet(),
            null(),
            START.monotonic,
        )
        .unwrap();
    let reply = hold_reply(&mut session, START, &OUTSTATION_REQUEST, other);
    assert_eq!(reply, (MASTER_REPLY.to_vec(), other));
    let (promise, _rx) = test_result();
    session.check_link_status(OUTSTATION, promise).unwrap();

    let Output::Transmit { tx, .. } = session.poll(START) else {
        panic!("nothing to transmit");
    };
    assert_eq!(owned(tx.chunk()), reply);
    assert!(commit(tx, START).is_some());
    let Output::Transmit { tx, .. } = session.poll(START) else {
        panic!("nothing to transmit");
    };
    assert_eq!(
        tx.chunk(),
        Chunk {
            bytes: &MASTER_REQUEST,
            destination: outstation,
        }
    );
}

// catches an unsolicited confirm sent where the association that accepted the response sends its
// requests instead of where the response came from: an outstation that answers from another
// socket than it's configured at would never get its confirm, and would repeat the response
#[test]
fn a_udp_unsolicited_confirm_goes_to_the_sender_of_the_response() {
    let _bound = WallClockBound::new();
    let (configured, sender) = udp_peers();
    let mut master: Master<_, TestCompletions> = udp_master(&master_config(), START.monotonic);
    let mut session = master.begin_session(None, START.monotonic);
    session
        .add_association(
            OUTSTATION,
            configured.socket_addr(),
            AssociationConfig::quiet(),
            null(),
            START.monotonic,
        )
        .unwrap();
    let unsolicited = Sequence::default();
    let frames = response_frames(
        OUTSTATION,
        &mut TransportSequence::default(),
        &unsol_null(unsolicited, false),
    );
    let Output::Wait { read, .. } = session.poll(START) else {
        panic!("expected the read arm");
    };
    let input = feed(read, &frames, sender).expect("the frames held no input");
    assert!(matches!(
        poll_once(pin!(input.handle(START))),
        Poll::Ready(())
    ));

    let Output::Transmit { tx, .. } = session.poll(START) else {
        panic!("expected the confirm");
    };
    let chunk = tx.chunk();
    assert_eq!(chunk.destination, sender);
    // after the link header and the transport header
    assert_eq!(chunk.bytes[11..13], unsol_confirm(unsolicited)[..]);
}

/// The length of the space the read arm of `session` lends, which must owe no reply
fn read_space(session: &mut Session<'_, NullHandler, TestCompletions>) -> usize {
    let Output::Wait { read, .. } = session.poll(START) else {
        panic!("expected the read arm");
    };
    let ReadStep::Read {
        read: mut token, ..
    } = read.step()
    else {
        panic!("expected a read");
    };
    token.space().len()
}

// catches a session that begins with what the session before left, whether that one ended or was
// dropped: the reply it left unwritten would be offered on the new connection, and the part of a
// frame it read would be joined to the new connection's bytes, leaving less than the whole buffer
// to read into
#[test]
fn a_new_session_starts_without_what_the_last_one_read() {
    let _bound = WallClockBound::new();
    let dropped: fn(Session<'_, NullHandler, TestCompletions>) = |session| drop(session);
    let ended: fn(Session<'_, NullHandler, TestCompletions>) = |session| {
        session.end(EndReason::Disabled, START.monotonic);
    };
    for end in [dropped, ended] {
        let mut master = core(null());
        let whole = read_space(&mut master.begin_session(None, START.monotonic));
        let mut session = master.begin_session(None, START.monotonic);
        // the session ends with a reply unwritten, the input it holds up and part of a frame
        // unread
        let read = [&OUTSTATION_REQUEST[..], &OUTSTATION_REQUEST[..4]].concat();
        hold_reply(&mut session, START, &read, PhysAddr::NONE);
        end(session);

        let mut session = master.begin_session(None, START.monotonic);
        assert_eq!(read_space(&mut session), whole);
    }
}
